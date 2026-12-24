use super::*;
use chrono::{DateTime, Utc};

pub(super) async fn capturing<S, T>(
    work: impl Future<Output = Result<T, Status>>,
    stream: &mut S,
    window: &mut CaptureWindow,
    credentials: &mut SessionCredentials,
    policy: &mut CapturePolicy,
    cancel: &CancellationToken,
) -> Result<Option<T>, Status>
where
    S: Stream<Item = Result<DeviceFrame, Status>> + Unpin,
{
    if !policy.conversational {
        return work.await.map(Some);
    }
    tokio::pin!(work);
    loop {
        tokio::select! { biased;
            _ = cancel.cancelled() => return Ok(None),
            result = &mut work => return result.map(Some),
            frame = stream.next() => {
                let Some(frame) = frame else { return Ok(None); };
                if !accept_capture(frame?, window, credentials, None, policy).await? { return Ok(None); }
            }
        }
    }
}

pub(super) struct VoiceTask {
    pub id: Uuid,
    pub revision: usize,
    pub text: String,
    pub received: DateTime<Utc>,
    pub notice: Option<String>,
    pub awaiting_receipt: bool,
}

impl VoiceTask {
    pub fn admission(&self, through_sequence: u64) -> session_event::Payload {
        session_event::Payload::TaskAdmitted(voice::TaskAdmitted {
            task_id: self.id.to_string(),
            revision: self.revision as u32,
            through_sequence,
        })
    }
    pub fn new(text: String, received: std::time::SystemTime) -> Self {
        Self {
            id: Uuid::new_v4(),
            revision: 1,
            text,
            received: received.into(),
            notice: None,
            awaiting_receipt: false,
        }
    }

    fn can_revise(&self, correction: &Self) -> bool {
        self.notice.is_none()
            && self.revision < 8
            && self.text.len() + correction.text.len() + "\n用户更正：".len() <= 16384
    }

    fn revise(&mut self, correction: &Self) {
        self.text.push_str("\n用户更正：");
        self.text.push_str(&correction.text);
        self.revision += 1;
    }

    pub async fn start(
        &self,
        lease: &SessionLease,
        boot: Uuid,
        controller: &mut TurnController,
        channel: &Arc<dyn ChannelAdapter>,
        owner: Uuid,
        privacy: i64,
        relationship: i64,
        runtime: &OutputRuntime,
        input: &VoiceInputHandle,
        cancel: CancellationToken,
    ) -> Result<VoiceOutput, Status> {
        let generation_epoch = controller
            .invalidate()
            .map_err(|_| Status::out_of_range("voice epoch exhausted"))?;
        let scope = VoiceScope {
            session_id: lease.id,
            device_boot_id: boot,
            generation_epoch,
        };
        fence_output(channel, scope, false, "voice_turn_replaced").await?;
        if lease.cancel.is_cancelled() {
            return Err(Status::cancelled("voice session ended"));
        }
        let request_id = Uuid::new_v4();
        let mut producer = runtime
            .delivery
            .begin_voice_output(
                owner,
                request_id,
                scope,
                channel.clone(),
                cancel.clone(),
                Some(runtime.hold_budget),
            )
            .map_err(|_| Status::resource_exhausted("voice output supervision unavailable"))?;
        let metadata = Arc::get_mut(&mut producer).expect("unpublished producer");
        metadata.dialogue_notice = self.notice.clone();
        if runtime.conversational && self.notice.as_deref() != Some(TIME_PROMPT) {
            let db = runtime.delivery.dialogue_db();
            journal::begin(db, self, request_id).await?;
            metadata.dialogue_db = Some(db.clone());
        }
        metadata.dialogue_task = runtime.conversational.then_some((self.id, self.revision));
        let output = producer.output();
        input
            .try_submit(RecognizedVoiceInput {
                request_id,
                output: Some(RecognizedVoiceOutput {
                    producer,
                    channel: channel.clone(),
                }),
                channel_id: lease.channel.clone(),
                user_id: owner.to_string(),
                transcript: self.text.clone(),
                session_id: lease.id,
                device_boot_id: boot,
                generation_epoch,
                cancel,
                source_received_at: self.received,
                source_privacy_epoch: privacy,
                source_relationship_epoch: relationship,
            })
            .map_err(|_| Status::resource_exhausted("voice processing capacity reached"))?;
        tracing::debug!(task_id=%self.id, revision=self.revision, %request_id, generation_epoch, "voice task admitted");
        Ok(output)
    }
}

/// Opening words may control audio, but only the endpoint can revise a task.
pub(super) fn correction_prefix(text: &str) -> Option<(&'static str, bool)> {
    let text = text.trim_matches([' ', '。', '，', ',', '.', '！', '!']);
    let tail = text.strip_prefix("不对")?.trim_start_matches([' ', '，', ',']);
    if tail.is_empty() {
        return Some(("不对", false));
    }
    ["改成", "改为", "改到", "换成", "换到"].into_iter()
        .find(|verb| tail.starts_with(verb)).map(|verb| (verb, true))
}

#[test]
fn only_correction_openings_can_block_audio() {
    assert_eq!(correction_prefix("不对。"), Some(("不对", false)));
    assert_eq!(correction_prefix("不对，改成周六"), Some(("改成", true)));
    for text in ["嗯嗯", "另外", "另外请改成周六", "不对吗？", "不对劲", "他说不对"] {
        assert_eq!(correction_prefix(text), None);
    }
}

/// A pause after a correction operator supplies no replacement value.
pub(super) fn missing_correction_target(text: &str) -> bool {
    let words = text.trim_matches([' ', '。', '，', ',', '.', '！', '!']);
    let rest = words.strip_prefix("不对").unwrap_or(words).trim_start_matches([' ', '，', ',']);
    words == "不对" || matches!(rest, "改成" | "改为" | "改到" | "换成" | "换到")
}

#[test]
fn correction_requires_a_replacement_value() {
    for text in ["不对。", "不对，改成", "改到"] {
        assert!(missing_correction_target(text));
    }
    for text in ["嗯嗯", "不对吗？", "另外改成周日", "不对，改成周六"] {
        assert!(!missing_correction_target(text));
    }
}

pub(super) fn correction(text: &str) -> bool {
    if text.trim_end().ends_with(['？', '?']) || text.trim_end_matches(['。', ' ']).ends_with('吗')
    {
        return false;
    }
    let text = text
        .trim_start_matches(['嗯', '，', ',', ' '])
        .to_ascii_lowercase();
    !["还有", "另外", "顺便"]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        && ([
            "不，",
            "不,",
            "不是",
            "不对",
            "改成",
            "改为",
            "改到",
            "换成",
            "换到",
            "换周",
            "我说错",
            "更正",
            "纠正",
            "actually,",
            "i meant ",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
            || subject(&text).is_some())
}

fn subject(text: &str) -> Option<&str> {
    // ASR may omit the comma between a correction cue and the actual subject.
    let mut text = text.trim_start_matches(['嗯', '，', ',', ' ']);
    for cue in ["不对", "我说错了", "我说错", "更正一下", "纠正一下"] {
        if let Some(rest) = text.strip_prefix(cue) {
            text = rest.trim_start_matches(['，', ',', ' ']);
            break;
        }
    }
    ["改成", "改到", "改为", "换成", "换到"]
        .iter()
        .find_map(|verb| {
            let (prefix, rest) = text.split_once(verb)?;
            let topic = prefix.trim().trim_start_matches('把');
            (!topic.is_empty() && topic.chars().count() <= 12 && !rest.trim().is_empty())
                .then_some(topic)
        })
}

#[cfg(test)]
#[test]
fn correction_cue_is_not_a_task_name() {
    assert_eq!(subject("不对改成周六的读书会请重新比较"), None);
    assert_eq!(subject("嗯，不对，把读书会改成周六"), Some("读书会"));
    assert_eq!(subject("把车票改到后天"), Some("车票"));
}

pub(super) fn schedule(
    mut task: VoiceTask,
    ongoing: bool,
    active: &mut Option<VoiceTask>,
    output: Option<&VoiceOutput>,
    pending: &mut std::collections::VecDeque<VoiceTask>,
) -> Option<VoiceTask> {
    if correction(&task.text) {
        let positions = pending
            .iter()
            .enumerate()
            .filter(|(_, item)| item.notice.is_none())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let has_active = ongoing && active.as_ref().is_some_and(|item| item.notice.is_none());
        let count = positions.len() + usize::from(has_active);
        let target = if let Some(topic) = subject(&task.text) {
            let mut matches = active
                .iter()
                .filter(|_| has_active)
                .chain(positions.iter().map(|index| &pending[*index]))
                .enumerate()
                .filter(|(_, item)| item.text.contains(topic));
            let first = matches.next().map(|(index, _)| index);
            first.filter(|_| matches.next().is_none())
        } else {
            (count == 1).then_some(0)
        };
        match target.filter(|index| *index < count) {
            Some(0) if has_active => {
                let current = active.as_mut().unwrap();
                if !current.can_revise(&task) {
                    task.notice = Some("这件事的更正过多，请重新说明完整要求。".into());
                } else if output.is_some_and(VoiceOutput::retire_for_revision) {
                    current.revise(&task);
                    return active.take();
                } else {
                    task.notice = Some(
                        "原任务已经开始调用工具，我没有重新执行。请先确认原操作的结果。".into(),
                    );
                }
            }
            Some(index) => {
                let current = &mut pending[positions[index - usize::from(has_active)]];
                if current.can_revise(&task) {
                    current.revise(&task);
                    return None;
                }
                task.notice = Some("这件事的更正过多，请重新说明完整要求。".into());
            }
            None => task.notice = Some("你想改哪一件事？请说明原任务和新条件。".into()),
        }
    }
    enqueue(task, pending);
    None
}

pub(super) fn enqueue(mut task: VoiceTask, pending: &mut std::collections::VecDeque<VoiceTask>) {
    const FULL: &str = "待办已满，新事项没有接下。请等一项说完再追加。";
    if pending.len() >= 8 {
        if pending
            .iter()
            .any(|item| item.notice.as_deref() == Some(FULL))
        {
            return;
        }
        task.notice = Some(FULL.into());
    }
    if task.notice.is_some() {
        pending.push_front(task);
    } else {
        pending.push_back(task);
    }
}

pub(super) fn backchannel(text: &str) -> bool {
    matches!(
        text.trim_matches(|ch: char| ch.is_whitespace() || "。，！？,.!?".contains(ch)),
        "嗯" | "嗯嗯" | "唔" | "对对对" | "mhm" | "uh-huh"
    )
}

fn time_phrase(text: &str) -> bool {
    [
        "今天",
        "明天",
        "后天",
        "明早",
        "明晚",
        "上午",
        "下午",
        "晚上",
        "分钟后",
        "小时后",
    ]
    .iter()
    .any(|part| text.contains(part))
        || text.match_indices(['点', ':', '：']).any(|(index, _)| {
            text[..index]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_digit() || "零一二三四五六七八九十两".contains(ch))
        })
        || ["周", "星期"].iter().any(|prefix| {
            text.split(prefix).skip(1).any(|tail| {
                tail.starts_with(['一', '二', '三', '四', '五', '六', '日', '天', '末'])
            })
        })
}

#[cfg(test)]
#[test]
fn reminder_content_is_not_a_clock_time() {
    for text in ["提醒我带点水", "提醒我联系周老师"] {
        assert!(!time_phrase(text));
    }
    for text in ["明早八点", "8:30", "周六", "星期天", "十分钟后"] {
        assert!(time_phrase(text));
    }
}

pub(super) const TIME_PROMPT: &str = "你想什么时候收到提醒？";
pub(super) fn ready(task: &VoiceTask, asked: &std::collections::HashSet<Uuid>) -> bool {
    !needs_time(task) || !asked.contains(&task.id)
}
pub(super) fn needs_time(task: &VoiceTask) -> bool {
    task.notice.is_none() && task.text.contains("提醒我") && !time_phrase(&task.text)
}
pub(super) fn resolve_time(
    reply: &mut VoiceTask,
    pending: &mut std::collections::VecDeque<VoiceTask>,
) -> bool {
    let text = reply.text.trim_matches(['，', '。', ' ']);
    if !time_phrase(text)
        || text.len() > 60
        || !text.chars().all(|ch| {
            "今天明后早晚周末星期一二三四五六七八九日上中下午凌晨点半时分零两十百过刻钟小时个：:0123456789 "
                .contains(ch)
        })
    {
        return false;
    }
    let mut candidates = pending.iter_mut().filter(|item| needs_time(item));
    let Some(task) = candidates.next() else {
        return false;
    };
    if candidates.next().is_some() || !task.can_revise(reply) {
        reply.notice = Some("请说要改的是哪件提醒，以及提醒时间。".into());
        return false;
    }
    task.revise(reply);
    true
}

#[cfg(test)]
#[test]
fn two_incomplete_reminders_do_not_claim_the_same_time() {
    let task = |text: &str| VoiceTask::new(text.into(), std::time::SystemTime::now());
    let mut pending =
        std::collections::VecDeque::from([task("提醒我带水"), task("提醒我带身份证")]);
    let mut reply = task("明早八点");
    assert!(!resolve_time(&mut reply, &mut pending));
    assert!(reply.notice.is_some());
    assert!(pending.iter().all(|item| item.revision == 1));
}

pub(super) fn corrected_parts<'a>(partial: &str, complete: &'a str) -> Option<(&'a str, &'a str)> {
    let partial = partial.trim_end_matches(['。', '，', ',', '.', ' ', '嗯']);
    if partial.is_empty() {
        return None;
    }
    let (revision, tail) = complete.split_at_checked(partial.len())?;
    if revision != partial {
        return None;
    }
    let tail = tail.trim_start_matches(['。', '，', ',', '.', ' ', '嗯']);
    ["还有", "另外", "顺便", "再帮我"]
        .iter()
        .any(|prefix| {
            tail.strip_prefix(prefix)
                .is_some_and(|rest| rest.chars().any(char::is_alphanumeric))
        })
        .then_some((revision, tail))
}
