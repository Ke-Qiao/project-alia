//! Interpret a fresh observation in this session. Acoustic endpointing,
//! permission to resume, and the lifetime of a business task stay separate.
use super::{
    CaptureWindow, ResumeKind, TurnObservation, TurnState, VoiceClip, VoiceTask, dialogue,
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SemanticRequest<T = String> {
    Listen,
    Pause,
    Resume(ResumeKind),
    Cancel,
    Respond(T),
    HoldCorrection,
    Clarify(&'static str),
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Stop,
    Continue,
    Wait,
}

// Whole utterances only. Do not strip quotes or search for command substrings.
fn phrase(text: &str) -> String {
    text.trim()
        .trim_matches(|c: char| ".,!?;:，。！？；：".contains(c))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn command(text: &str) -> Option<Control> {
    match text {
        "继续" | "继续说" | "接着说" | "请继续" | "继续吧" | "continue" | "please continue"
        | "go on" | "resume" | "resume speaking" => Some(Control::Continue),
        "停止" | "停止播放" | "别说了" | "不用说了" | "不要继续" | "不要继续说了" | "stop"
        | "stop speaking" | "cancel" | "cancel that" => Some(Control::Stop),
        "等一下" | "先等一下" | "先停一下" | "暂停" | "稍等" | "稍等一下" | "先别说了"
        | "等一等" | "停一下" | "pause" | "hold on" => Some(Control::Wait),
        _ => None,
    }
}

/// Original non-conversational policy. In particular, partial text cannot
/// authorize a resume and a Backchannel can never lift an explicit hold.
pub(super) fn semantic_request(observation: &TurnObservation) -> SemanticRequest {
    match observation.state {
        TurnState::Incomplete => SemanticRequest::Listen,
        TurnState::Wait => SemanticRequest::Pause,
        TurnState::Backchannel => SemanticRequest::Resume(ResumeKind::FreshBackchannel),
        TurnState::Complete => {
            let transcript = observation.transcript.trim();
            let normalized = phrase(transcript);
            match command(&normalized) {
                Some(Control::Continue) => SemanticRequest::Resume(ResumeKind::ExplicitContinue),
                Some(Control::Stop) => SemanticRequest::Cancel,
                _ => SemanticRequest::Respond(transcript.to_owned()),
            }
        }
    }
}

// A filler and a command can share one detection window. Only drop leading
// hesitation and a polite wrapper. Never search for a command inside a
// report, a negation or a longer request. Keep the original ASR text for
// evidence, stability comparisons and the actual tasks.
fn directive(text: &str) -> &str {
    let text = text.trim_start_matches(['嗯', '唔', '呃', '，', ',', ' ', '…']);
    let direct = ["麻烦你", "麻烦", "请"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text)
        .trim_start_matches(['，', ',', ' ']);
    direct.strip_suffix('吧').unwrap_or(direct).trim_end()
}

fn conversational_command(text: &str) -> Option<Control> {
    let direct = directive(text);
    if let Some(control) = command(direct) {
        return Some(control);
    }
    if matches!(
        direct,
        "暂停一下" | "稍微等一下" | "停一停" | "先停一停" | "等一会儿" | "稍等一会儿"
    ) {
        return Some(Control::Wait);
    }
    if let Some(verb) = direct
        .strip_prefix("接着")
        .or_else(|| direct.strip_prefix("继续"))
        && matches!(
            verb,
            "讲" | "说" | "往下讲" | "往下说" | "讲下去" | "说下去"
        )
    {
        return Some(Control::Continue);
    }
    if let Some(rest) = ["别", "不要", "不用"]
        .iter()
        .find_map(|prefix| direct.strip_prefix(prefix))
    {
        let verb = rest
            .strip_prefix('再')
            .or_else(|| rest.strip_prefix("继续"))
            .unwrap_or(rest);
        if matches!(verb, "说了" | "讲了") {
            return Some(Control::Stop);
        }
    }
    if let Some(rest) = direct
        .strip_prefix("讲到")
        .or_else(|| direct.strip_prefix("说到"))
        && let Some(ending) = ["这里", "这儿", "这"]
            .iter()
            .find_map(|location| rest.strip_prefix(location))
        && matches!(ending, "就行了" | "就好" | "就好了" | "就可以了" | "为止")
    {
        return Some(Control::Stop);
    }
    None
}

// During narration, a short agreement with no other content is feedback.
// Outside a reply it might instead answer a pending question.
fn agreement(text: &str) -> bool {
    text.strip_prefix('对').is_some_and(|rest| {
        matches!(
            rest.trim_start_matches(['，', ',', ' ']),
            "就是这样" | "是这样" | "没错"
        )
    })
}

fn negated_stop(text: &str) -> bool {
    let Some(rest) = ["别", "不要", "不用", "不许"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
    else {
        return false;
    };
    ["停止播放", "停止", "停下来", "停"].iter().any(|verb| {
        rest.strip_prefix(verb).is_some_and(|tail| {
            let tail = tail.trim_start_matches(['，', ',', ' ']);
            tail.is_empty() || tail.starts_with("继续") || tail.starts_with("接着")
        })
    })
}

pub(super) const RESTATE: &str = "我没能完整听清。请分成短句再说一遍。";
const REPEAT_CHANGE: &str = "我没听全你的更正。请再说一次要改哪件事、改成什么。";
const MAX_TRANSCRIPT_BYTES: usize = 16_384;

#[derive(Default)]
pub(super) struct Listening {
    // This state never outlives a single utterance, including across retries.
    pub(super) detector_calls: u32,
    split: bool,
    correction: Option<String>,
    correction_audio: Option<VoiceClip>,
    prefix_audio: Option<VoiceClip>,
    prefix: String,
    reviewing: Option<(u64, String)>,
}

impl Listening {
    fn review(&mut self, window: &mut CaptureWindow, phrase: String) {
        self.reviewing = Some((window.revision(), phrase));
        window.recheck_after_silence();
    }

    pub(super) fn decide(
        &mut self,
        observation: &TurnObservation,
        window: &mut CaptureWindow,
        active: Option<&str>,
        waiting: bool,
        watching: bool,
        pending: &std::collections::VecDeque<dialogue::VoiceTask>,
    ) -> SemanticRequest {
        use SemanticRequest::*;
        let state = observation.state;
        let text = observation.transcript.trim();
        let normalized = phrase(text);
        let review = self
            .reviewing
            .take()
            .filter(|(rev, _)| *rev == window.revision());
        let stable = review
            .as_ref()
            .is_some_and(|(_, first)| first == &normalized);
        let ongoing = active.is_some();
        let live = ongoing || waiting || !pending.is_empty();
        let repair = (ongoing || !pending.is_empty()) && dialogue::correction(text);
        let unclear = !repair && active.is_some_and(|task| dialogue::unclear_edit(task, text));
        // A second view of the same sound cannot be used as an independent
        // command. If its words changed, require fresh speech for any action.
        if review.is_some() && !stable {
            return if self.correction.is_some() {
                Clarify(REPEAT_CHANGE)
            } else {
                Ignore
            };
        }
        if self.prefix_audio.is_some() {
            // A fragment after a long pause is part of the same utterance.
            // No short suffix can independently release an explicit wait.
            if state == TurnState::Incomplete {
                return self.retain_fragment(window, text);
            }
            if state != TurnState::Complete
                || conversational_command(&normalized).is_some()
                || dialogue::backchannel(&normalized)
                || self.prefix.len() + text.len() > MAX_TRANSCRIPT_BYTES
            {
                return Clarify(RESTATE);
            }
            if text.is_empty() || self.prefix.is_empty() {
                self.prefix.clear();
            } else {
                self.prefix.push_str(text);
            }
            return Respond(std::mem::take(&mut self.prefix));
        }
        // A parked operation has no live producer. A spoken stop still
        // withdraws permission to present its eventual receipt.
        if live || watching {
            match conversational_command(&normalized) {
                // Easy-Turn uses Wait for both a short hold and an end request.
                Some(Control::Stop) if matches!(state, TurnState::Wait | TurnState::Complete) => {
                    return Cancel;
                }
                Some(Control::Wait) => return Pause,
                Some(Control::Continue) if state != TurnState::Wait => {
                    if state == TurnState::Complete || stable {
                        return Resume(ResumeKind::ExplicitContinue);
                    }
                    // A word such as “继续” may still grow into “继续解释…”.
                    // Recheck only after additional actual silence. New speech
                    // changes the revision, invalidating the first reading.
                    self.review(window, normalized);
                    return Listen;
                }
                _ => {}
            }
        }
        if live {
            let words = directive(&normalized);
            if (state == TurnState::Wait && dialogue::reported_speech(words)) || negated_stop(words)
            {
                return Ignore;
            }
            if state != TurnState::Wait
                && (dialogue::backchannel(&normalized)
                    || ((ongoing || waiting) && agreement(words)))
            {
                return Resume(ResumeKind::FreshBackchannel);
            }
            // Unknown short overlaps are easy to mistake for independent
            // commands. Require corroboration before accepting one. Keep
            // listening if new speech invalidates the first interpretation.
            if window.brief_speech()
                && review.is_none()
                && !repair
                && matches!(state, TurnState::Incomplete | TurnState::Complete)
                && !(state == TurnState::Complete
                    && (dialogue::addition(text)
                        || (dialogue::time_reply(text)
                            && pending.iter().any(dialogue::needs_time))))
            {
                self.review(window, normalized);
                return Listen;
            }
        }
        if repair || unclear {
            let needs_context = review.is_none()
                && active.is_some_and(|task| dialogue::unanchored_repair(task, text));
            if state == TurnState::Incomplete
                || dialogue::missing_change(text)
                || needs_context
                || unclear
            {
                if review.is_some() {
                    return Clarify(REPEAT_CHANGE);
                }
                self.correction = Some(text.to_owned());
                self.review(window, normalized);
                return if ongoing && !waiting {
                    HoldCorrection
                } else {
                    Listen
                };
            }
            if state == TurnState::Backchannel {
                return Respond(text.to_owned());
            }
        }
        match semantic_request(observation) {
            Respond(ref value) if dialogue::backchannel(value) => {
                Resume(ResumeKind::FreshBackchannel)
            }
            Listen if state == TurnState::Incomplete => self.retain_fragment(window, text),
            other => other,
        }
    }

    fn retain_fragment(&mut self, window: &mut CaptureWindow, text: &str) -> SemanticRequest {
        // The detector owns an immutable snapshot of this exact pause.
        if window.split_at_pause() {
            self.split = true;
            if self.prefix.len() + text.len() + '，'.len_utf8() > MAX_TRANSCRIPT_BYTES {
                return SemanticRequest::Clarify(RESTATE);
            }
            if text.is_empty() || (self.prefix_audio.is_some() && self.prefix.is_empty()) {
                self.prefix.clear();
            } else {
                self.prefix.push_str(text);
                self.prefix.push('，');
            }
        }
        SemanticRequest::Listen
    }

    /// Couple the selected action to the exact window passed to this
    /// detector request. No task can be dispatched from text alone.
    pub(super) fn freeze(
        &mut self,
        request: SemanticRequest,
        origin: &std::sync::Arc<super::CaptureOrigin>,
        snapshot: super::CaptureSnapshot,
        id: alia_core::voice::DetectionId,
        input: &super::VoiceInputHandle,
        received: Option<std::time::SystemTime>,
    ) -> Result<SemanticRequest<(VoiceTask, Option<VoiceTask>)>, super::Status> {
        use super::Status;
        use SemanticRequest::*;
        let calls = self.detector_calls;
        let capture = || {
            VoiceClip::captured(origin, snapshot, id, calls)
                .map_err(|_| Status::resource_exhausted("voice input budget exceeded"))
        };
        let action = match request {
            Respond(text) => {
                let received = received.ok_or_else(|| Status::internal("missing voice source"))?;
                let deployment = input
                    .snapshot_for_admission()
                    .map_err(|_| Status::unavailable("voice deployment unavailable"))?;
                match self.tasks(text, capture()?, received, deployment) {
                    Some(tasks) => Respond(tasks),
                    None => Clarify(RESTATE),
                }
            }
            Listen | HoldCorrection => {
                if (self.split || self.correction.is_some()) && self.retain(capture()?).is_err() {
                    Clarify(RESTATE)
                } else if request == HoldCorrection {
                    HoldCorrection
                } else {
                    Listen
                }
            }
            Pause => Pause,
            Resume(kind) => Resume(kind),
            Cancel => Cancel,
            Clarify(message) => Clarify(message),
            Ignore => Ignore,
        };
        if !matches!(action, Listen | HoldCorrection) {
            *self = Self::default();
        }
        Ok(action)
    }

    fn retain(&mut self, clip: VoiceClip) -> anyhow::Result<()> {
        if std::mem::take(&mut self.split) {
            if let Some(prefix) = &mut self.prefix_audio {
                prefix.append(clip)?;
            } else {
                self.prefix_audio = Some(clip);
            }
            self.detector_calls = 0;
        } else {
            self.correction_audio = Some(clip);
        }
        Ok(())
    }

    fn tasks(
        &mut self,
        text: String,
        mut clip: VoiceClip,
        received: std::time::SystemTime,
        deployment: Option<std::sync::Arc<crate::deployment::DeploymentSnapshot>>,
    ) -> Option<(VoiceTask, Option<VoiceTask>)> {
        let task = |text: String, audio| VoiceTask {
            audio: Some(audio),
            deployment: deployment.clone(),
            ..VoiceTask::new(text, received)
        };
        if let Some(mut prefix) = self.prefix_audio.take() {
            prefix.append(clip).ok()?;
            clip = prefix;
        }
        if let Some((revision, tail)) = self
            .correction
            .as_deref()
            .and_then(|partial| dialogue::corrected_parts(partial, &text))
        {
            // The text identifies tasks only. The earlier detector's real
            // pause and matching samples are the only possible split point.
            if dialogue::missing_change(revision) {
                return None;
            }
            let first = self.correction_audio.take()?;
            clip.split_after(&first).ok()?;
            return Some((
                task(revision.to_owned(), first),
                Some(task(tail.to_owned(), clip)),
            ));
        }
        if dialogue::correction(&text)
            && text
                .char_indices()
                .skip(1)
                .any(|(i, _)| dialogue::addition(&text[i..]))
        {
            return None;
        }
        Some((task(text, clip), None))
    }
}

#[cfg(test)]
mod tests {
    use super::{Control::*, conversational_command, directive, negated_stop};

    #[test]
    fn polite_wrappers_never_strip_a_topic_or_reverse_a_negation() {
        for (words, control) in [
            ("嗯嗯，停止播放", Stop),
            ("唔，先别说了", Wait),
            ("呃…请接着说", Continue),
            ("请继续往下讲", Continue),
            ("麻烦你接着说下去吧", Continue),
            ("先别说了", Wait),
            ("请暂停一下吧", Wait),
            ("请不要再讲了", Stop),
            ("麻烦你，讲到这儿就好", Stop),
        ] {
            assert_eq!(conversational_command(words), Some(control), "{words}");
        }
        for words in [
            "嗯嗯",
            "嗯，除了停止播放还有哪些功能",
            "嗯，接着讲下一张票的事",
            "嗯嗯不要停止播放",
            "嗯……他说请别说了",
            "请不要停止播放",
            "他说不要再讲了",
            "如果我说到这儿就好",
            "接着讲吧是什么意思",
            "请继续说一下票价",
            "请继续解释刚才的问题",
            "说到这里就行了吗",
            "不要再讲这个故事了",
        ] {
            assert_eq!(conversational_command(words), None, "{words}");
        }
        assert!(negated_stop(directive("请不要停止播放")));
    }
}
