//! One connection owner per authenticated device session. The Host alone requests
//! steps, and only the serialized voice actor may open or end an activity.
//! No protocol cursor, provider identity, or socket escapes to the tool host.
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use futures::FutureExt;
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    deployment::LiveBinding,
    providers::{
        ToolCall, ToolDefinition, ToolResult,
        realtime::{LiveEvent, LiveInput, RealtimeSession},
    },
};

pub(crate) const MAX_UPLINK: usize = 8 << 20;
const MAX_DOWNLINK: usize = 30 * 48_000;
const MAX_ITEMS: usize = 64;
const MAX_QUEUED: usize = 1024 * 1024;
const MAX_AUDIO_QUEUE: usize = 32_000;
const MAX_VIDEO_AGE: Duration = Duration::from_millis(1500);
const MAX_WAIT: Duration = Duration::from_secs(30);

pub(crate) struct LiveReply {
    pub calls: Vec<ToolCall>,
    pub pcm: Vec<u8>,
}

struct Request {
    system: String,
    tools: Vec<ToolDefinition>,
    results: Vec<(String, ToolResult)>,
    scope: String,
    reply: oneshot::Sender<LiveReply>,
}

#[derive(Default)]
struct Counts {
    bytes: AtomicUsize,
    samples: AtomicUsize,
    sent_ports: AtomicUsize,
    dropped: AtomicUsize,
    max_age_ms: AtomicUsize,
    peak_frames: AtomicUsize,
    peak_bytes: AtomicUsize,
    peak_audio: AtomicUsize,
    peak_candidate: AtomicUsize,
    commits: AtomicUsize,
}

pub(crate) struct LiveTurn {
    binding: Arc<LiveBinding>,
    requests: mpsc::Sender<Request>,
    cancel: CancellationToken,
    counts: Arc<Counts>,
}

impl LiveTurn {
    pub(crate) fn generation(&self) -> Uuid {
        self.binding.generation
    }
    pub(crate) fn media_bytes(&self) -> usize {
        self.counts.bytes.load(Ordering::Relaxed)
    }
    pub(crate) fn sent_ports(&self) -> Vec<&'static str> {
        let sent = self.counts.sent_ports.load(Ordering::Acquire);
        ["audio", "frame", "image", "text", "commit"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (sent & (1 << i) != 0).then_some(name))
            .collect()
    }
    pub(crate) fn audio_frames(&self) -> usize {
        self.counts.samples.load(Ordering::Relaxed)
    }

    pub(crate) async fn step(
        &self,
        system: &str,
        tools: &[ToolDefinition],
        results: Vec<(String, ToolResult)>,
        scope: &str,
    ) -> Result<LiveReply> {
        ensure!(
            !self.cancel.is_cancelled() && !scope.is_empty(),
            "closed Live scope"
        );
        ensure!(
            self.binding.tools || tools.is_empty(),
            "Live tools disabled"
        );
        self.binding.check_active()?;
        let (reply, response) = oneshot::channel();
        self.requests
            .try_send(Request {
                system: system.into(),
                tools: tools.to_vec(),
                results,
                scope: scope.into(),
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Live turn closed or already processing"))?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => bail!("Live attempt retired"),
            reply = response => reply.context("Live response unavailable"),
        }
    }
}

/// At most one unsent camera update. Never evict speech, a selected image,
/// the activity boundary or a message to make room for a newer picture.
struct Item {
    captured: Instant,
    value: LiveInput,
    bytes: usize,
    audio: usize,
}
#[derive(Default)]
struct Pending {
    queue: VecDeque<Item>,
    bytes: usize,
    audio: usize,
    ended: bool,
}
#[derive(Default)]
pub(crate) struct Uplink {
    pending: Mutex<Pending>,
    notify: Notify,
    counts: Arc<Counts>,
}

impl Uplink {
    pub(crate) fn push(&self, value: LiveInput, captured: Instant) -> Result<()> {
        let mut p = self.pending.lock().unwrap();
        ensure!(!p.ended, "activity already committed");
        let (bytes, audio) = match &value {
            LiveInput::Audio(bytes) => (bytes.len(), bytes.len()),
            LiveInput::Video(bytes) | LiveInput::Image(bytes) => (bytes.len(), 0),
            LiveInput::Text(text) => (text.len(), 0),
            LiveInput::End => (0, 0),
            _ => bail!("not a device frame"),
        };
        let video = matches!(&value, LiveInput::Video(_));
        if (video || p.bytes + bytes > MAX_QUEUED || p.queue.len() >= MAX_ITEMS - 1)
            && let Some(i) = p
                .queue
                .iter()
                .position(|s| matches!(s.value, LiveInput::Video(_)))
        {
            p.bytes -= p.queue.remove(i).unwrap().bytes;
            self.drop_video();
        }
        if video
            && (p.queue.len() >= MAX_ITEMS - 2 || p.bytes + bytes > MAX_QUEUED - MAX_AUDIO_QUEUE)
        {
            self.drop_video();
            return Ok(());
        }
        let end = matches!(&value, LiveInput::End);
        ensure!(
            p.queue.len() < MAX_ITEMS - usize::from(!end)
                && p.bytes + bytes <= MAX_QUEUED
                && p.audio + audio <= MAX_AUDIO_QUEUE,
            "Live uplink gap: queue limit"
        );
        p.bytes += bytes;
        p.audio += audio;
        p.ended = end;
        p.queue.push_back(Item {
            captured,
            value,
            bytes,
            audio,
        });
        self.counts
            .peak_frames
            .fetch_max(p.queue.len(), Ordering::Relaxed);
        self.counts.peak_bytes.fetch_max(p.bytes, Ordering::Relaxed);
        self.counts.peak_audio.fetch_max(p.audio, Ordering::Relaxed);
        drop(p);
        self.notify.notify_one();
        Ok(())
    }

    pub(crate) fn drop_video(&self) {
        self.counts.dropped.fetch_add(1, Ordering::Relaxed);
    }

    async fn pop(&self) -> Item {
        loop {
            {
                let mut p = self.pending.lock().unwrap();
                if let Some(item) = p.queue.pop_front() {
                    p.bytes -= item.bytes;
                    p.audio -= item.audio;
                    return item;
                }
            }
            self.notify.notified().await;
        }
    }
}

pub(crate) type Recheck =
    Arc<dyn Fn() -> futures::future::BoxFuture<'static, Result<()>> + Send + Sync>;

/// Owned by a single driver, returned to the same authenticated session only
/// after a terminal or a barge-in with a pending remote interruption fence.
pub(crate) struct Link {
    session: RealtimeSession,
    generation: Uuid,
    scope: String,
    tools: Vec<ToolDefinition>,
    interrupt: bool,
    last_video: Option<Instant>,
    seen: HashSet<String>,
}

impl Link {
    pub(crate) fn waiting_for_interrupt(&self) -> bool {
        self.interrupt
    }

    pub(crate) async fn close(self) {
        self.session.close().await;
    }
}

pub(crate) struct Driver {
    binding: Arc<LiveBinding>,
    requests: mpsc::Receiver<Request>,
    cancel: CancellationToken,
    pub(crate) replace: CancellationToken,
    pub(crate) uplink: Arc<Uplink>,
    check: Recheck,
}

pub(crate) fn channel(
    binding: Arc<LiveBinding>,
    cancel: CancellationToken,
    check: Recheck,
) -> (Arc<LiveTurn>, Driver) {
    let (tx, requests) = mpsc::channel(1);
    let uplink = Arc::<Uplink>::default();
    let turn = Arc::new(LiveTurn {
        binding: binding.clone(),
        requests: tx,
        cancel: cancel.clone(),
        counts: uplink.counts.clone(),
    });
    (
        turn,
        Driver {
            binding,
            requests,
            cancel,
            replace: CancellationToken::new(),
            uplink,
            check,
        },
    )
}

impl Driver {
    async fn verify(&self) -> Result<()> {
        self.binding.check_active()?;
        (self.check)().await?;
        ensure!(!self.cancel.is_cancelled(), "retired Live session");
        Ok(())
    }

    pub(crate) async fn run(mut self, mut link: Option<Link>) -> Result<Option<Link>> {
        let mut can_interrupt = false;
        let cancel = self.cancel.clone();
        let replace = self.replace.clone();
        let result = tokio::select! {
            biased;
            _ = replace.cancelled() => Ok(false),
            _ = cancel.cancelled() => Ok(false),
            result = tokio::time::timeout(Duration::from_secs(120),self.drive(&mut link,&mut can_interrupt)) =>
                result.context("Live attempt deadline").and_then(|r|r).map(|_| true),
        };
        // Release queued bytes now, even if the playback tail retains Active.
        *self.uplink.pending.lock().unwrap() = Pending {
            ended: true,
            ..Default::default()
        };
        let c = &self.uplink.counts;
        tracing::debug!(generation=%self.binding.generation,
            bytes=c.bytes.load(Ordering::Relaxed),samples=c.samples.load(Ordering::Relaxed),
            dropped=c.dropped.load(Ordering::Relaxed),max_age_ms=c.max_age_ms.load(Ordering::Relaxed),
            peak_frames=c.peak_frames.load(Ordering::Relaxed),peak_bytes=c.peak_bytes.load(Ordering::Relaxed),
            peak_audio=c.peak_audio.load(Ordering::Relaxed),peak_candidate=c.peak_candidate.load(Ordering::Relaxed),
            commits=c.commits.load(Ordering::Relaxed),"Live transport released");
        if matches!(result, Ok(true)) {
            return Ok(link);
        }
        if replace.is_cancelled()
            && can_interrupt
            && let Some(old) = &mut link
        {
            old.interrupt = true;
            return Ok(link);
        }
        cancel.cancel();
        if let Some(link) = link {
            link.close().await;
        }
        result.map(|_| None)
    }

    async fn drive(&mut self, owner: &mut Option<Link>, can_interrupt: &mut bool) -> Result<()> {
        let request = tokio::time::timeout(MAX_WAIT, self.requests.recv())
            .await?
            .context("Live Host closed before admission")?;
        ensure!(request.results.is_empty(), "unsolicited result");
        self.verify().await?;
        let reuse = owner.as_ref().is_some_and(|old| {
            old.generation == self.binding.generation
                && old.scope == request.scope
                && old.tools == request.tools
                // A tool response can contain transient, separately authorized evidence.
                // Without a fresh read-set proof it cannot be carried into another turn.
                && old.seen.is_empty()
        });
        if !reuse && let Some(previous) = owner.take() {
            previous.close().await;
        }
        if owner.is_none() {
            let b = &self.binding;
            let session = RealtimeSession::connect_bound(
                b,
                &request.system,
                &request.tools,
                CancellationToken::new(),
            )
            .await?;
            *owner = Some(Link {
                session,
                generation: b.generation,
                scope: request.scope.clone(),
                tools: request.tools.clone(),
                interrupt: false,
                last_video: None,
                seen: HashSet::new(),
            });
        }
        let link = owner.as_mut().unwrap();
        self.verify().await?;
        let sender = link.session.sender();
        // Never relabel a late event from a previous completed turn.
        if !link.interrupt {
            while let Some(event) = link.session.recv().now_or_never() {
                ensure!(
                    matches!(event?, LiveEvent::Complete),
                    "unexpected late Live event"
                );
            }
        }
        sender.send(LiveInput::Start).await?;
        let mut supplied = false;
        let counts = &self.uplink.counts;
        loop {
            let item = tokio::time::timeout(MAX_WAIT, self.uplink.pop()).await?;
            let end = matches!(item.value, LiveInput::End);
            if end {
                ensure!(supplied, "empty Live activity");
                if link.interrupt {
                    tokio::time::timeout(Duration::from_secs(3), async {
                        let mut interrupted = false;
                        loop {
                            match link.session.recv().await? {
                                LiveEvent::Interrupted => interrupted = true,
                                LiveEvent::Complete => {
                                    ensure!(
                                        interrupted,
                                        "previous activity has no interruption fence"
                                    );
                                    return Ok::<_, anyhow::Error>(());
                                }
                                LiveEvent::Calls(_) => bail!("unknown prior effect"),
                                _ => (),
                            }
                        }
                    })
                    .await??;
                    link.interrupt = false;
                }
            }
            let video = matches!(item.value, LiveInput::Video(_));
            let image = matches!(item.value, LiveInput::Image(_));
            // Both share the native video field. A selected image cannot be
            // silently dropped or overtaken by the next text message.
            if image && let Some(last) = link.last_video {
                tokio::time::sleep_until(last + Duration::from_secs(1)).await;
            }
            if video
                && (item.captured.elapsed() > MAX_VIDEO_AGE
                    || link
                        .last_video
                        .is_some_and(|at: Instant| at.elapsed() < Duration::from_secs(1)))
            {
                self.uplink.drop_video();
                continue;
            }
            if let LiveInput::Video(jpeg) | LiveInput::Image(jpeg) = &item.value {
                let meta = tokio::time::timeout(
                    Duration::from_secs(1),
                    crate::media::inspect::inspect("image/jpeg", jpeg),
                )
                .await??;
                ensure!(
                    meta["width"].as_u64().is_some_and(|v| v <= 1280)
                        && meta["height"].as_u64().is_some_and(|v| v <= 1280),
                    "Live JPEG dimensions"
                );
            }
            self.verify().await?;
            if video {
                let age = item.captured.elapsed();
                if age > MAX_VIDEO_AGE {
                    self.uplink.drop_video();
                    continue;
                }
                counts
                    .max_age_ms
                    .fetch_max(age.as_millis() as usize, Ordering::Relaxed);
            }
            if item.audio > 0 {
                ensure!(
                    item.captured.elapsed() <= Duration::from_secs(2),
                    "stale Live audio gap"
                );
                ensure!(
                    counts.samples.load(Ordering::Relaxed) + item.audio / 2 <= 60 * 16_000,
                    "Live audio duration"
                );
            }
            ensure!(
                counts.bytes.load(Ordering::Relaxed) + item.bytes <= MAX_UPLINK,
                "Live upload budget"
            );
            let port = match &item.value {
                LiveInput::Audio(_) => 1,
                LiveInput::Video(_) => 2,
                LiveInput::Image(_) => 4,
                LiveInput::Text(_) => 8,
                LiveInput::End => 16,
                _ => 0,
            };
            sender.send(item.value).await?;
            counts.sent_ports.fetch_or(port, Ordering::Release);
            if video || image {
                link.last_video = Some(Instant::now());
            }
            counts.bytes.fetch_add(item.bytes, Ordering::Relaxed);
            counts.samples.fetch_add(item.audio / 2, Ordering::Relaxed);
            supplied |= !end && !video;
            if end {
                counts.commits.fetch_add(1, Ordering::Relaxed);
                break;
            }
        }
        let mut awaiting = Some(request.reply);
        let mut generated = Vec::new();
        let mut text_bytes = 0usize;
        let mut received = 0;
        let mut frames = 0;
        *can_interrupt = true;
        loop {
            frames += 1;
            ensure!(frames <= 4096, "Live response frame budget");
            let event = tokio::time::timeout(MAX_WAIT, link.session.recv()).await??;
            match event {
                LiveEvent::Audio(pcm) => {
                    received += pcm.len();
                    ensure!(
                        !pcm.is_empty() && pcm.len() % 2 == 0 && received <= MAX_DOWNLINK,
                        "invalid or excessive Live PCM"
                    );
                    generated.extend_from_slice(&pcm);
                    counts
                        .peak_candidate
                        .fetch_max(generated.len(), Ordering::Relaxed);
                }
                LiveEvent::Text(text)
                | LiveEvent::InputTranscript(text)
                | LiveEvent::OutputTranscript(text) => {
                    // These are distinct from submitted text. No transcript is
                    // requested, persisted or used as a command in this mode.
                    text_bytes += text.len();
                    ensure!(text_bytes <= 64 * 1024, "Live text budget");
                }
                LiveEvent::Calls(calls) => {
                    *can_interrupt = false;
                    ensure!(
                        self.binding.tools
                            && !link.tools.is_empty()
                            && !calls.is_empty()
                            && calls
                                .iter()
                                .all(|call| link.seen.insert(call.call_id.clone())),
                        "duplicate or unauthorized Live call"
                    );
                    generated.clear();
                    self.verify().await?;
                    awaiting
                        .take()
                        .context("concurrent Live batch")?
                        .send(LiveReply {
                            calls,
                            pcm: Vec::new(),
                        })
                        .map_err(|_| anyhow::anyhow!("Live proposal abandoned"))?;
                    let next = tokio::select! {
                        biased;
                        _ = link.session.recv() => bail!("Live batch cancelled or interrupted before receipt"),
                        next = tokio::time::timeout(MAX_WAIT,self.requests.recv()) => next?.context("Live result abandoned")?,
                    };
                    ensure!(
                        next.scope == link.scope && !next.results.is_empty(),
                        "Live receipt scope changed"
                    );
                    self.verify().await?;
                    sender.send(LiveInput::Results(next.results)).await?;
                    awaiting = Some(next.reply);
                }
                LiveEvent::Complete => {
                    *can_interrupt = false;
                    ensure!(!generated.is_empty(), "empty Live terminal");
                    self.verify().await?;
                    let pcm = convert_reply(&generated)?;
                    awaiting
                        .take()
                        .context("unexpected terminal")?
                        .send(LiveReply {
                            calls: Vec::new(),
                            pcm,
                        })
                        .map_err(|_| anyhow::anyhow!("Live terminal abandoned"))?;
                    return Ok(());
                }
                LiveEvent::Interrupted | LiveEvent::Cancelled(_) => {
                    bail!("Live attempt interrupted")
                }
            }
        }
    }
}

fn convert_reply(pcm: &[u8]) -> Result<Vec<u8>> {
    let mut resampler = alia_core::resampler::PcmResampler::new(24_000, 16_000)?;
    let mut out = Vec::with_capacity((pcm.len() / 2 * 2).div_ceil(3) * 2);
    let mut append = |samples: Vec<f64>| {
        for sample in samples {
            out.extend_from_slice(&(sample.round() as i16).to_le_bytes());
        }
    };
    for chunk in pcm.chunks(4800) {
        let samples: Vec<_> = chunk
            .chunks_exact(2)
            .map(|v| i16::from_le_bytes([v[0], v[1]]) as f64)
            .collect();
        append(resampler.push(&samples)?);
    }
    append(resampler.finish()?);
    Ok(out)
}

#[cfg(test)]
pub(crate) fn test_turn(
    binding: Arc<LiveBinding>,
    cancel: CancellationToken,
    inputs: Vec<LiveInput>,
) -> (Arc<LiveTurn>, tokio::task::JoinHandle<Result<()>>) {
    let (turn, driver) = channel(binding, cancel, Arc::new(|| Box::pin(async { Ok(()) })));
    for item in inputs.into_iter().chain([LiveInput::End]) {
        driver.uplink.push(item, Instant::now()).unwrap();
    }
    (
        turn,
        tokio::spawn(async move {
            if let Some(link) = driver.run(None).await? {
                link.close().await;
            }
            Ok(())
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn p4_04_only_latest_video_survives_pressure_and_audio_gap_is_explicit() {
        let uplink = Uplink::default();
        let now = Instant::now();
        for n in 0..=199u8 {
            uplink
                .push(LiveInput::Video(vec![n; 512 * 1024]), now)
                .unwrap();
            if n % 20 == 0 {
                uplink.push(LiveInput::Audio(vec![n; 3200]), now).unwrap();
            }
        }
        assert!(uplink.push(LiveInput::Audio(vec![0; 2]), now).is_err());
        uplink.push(LiveInput::End, now).unwrap();
        for n in (0..200u8).step_by(20) {
            let LiveInput::Audio(bytes) = uplink.pop().await.value else {
                panic!("voice order lost")
            };
            assert!(bytes.iter().all(|&b| b == n));
        }
        let LiveInput::Video(bytes) = uplink.pop().await.value else {
            panic!("camera ordered incorrectly")
        };
        assert!(bytes.iter().all(|&b| b == 199));
        assert!(matches!(uplink.pop().await.value, LiveInput::End));
        let counts = &uplink.counts;
        let peak = counts.peak_bytes.load(Ordering::Relaxed);
        assert_eq!(counts.peak_frames.load(Ordering::Relaxed), 12);
        assert_eq!(counts.peak_audio.load(Ordering::Relaxed), MAX_AUDIO_QUEUE);
        assert_eq!(counts.dropped.load(Ordering::Relaxed), 199);
        assert_eq!(peak, 512 * 1024 + MAX_AUDIO_QUEUE);
        let p = uplink.pending.lock().unwrap();
        assert_eq!((p.bytes, p.audio, p.queue.len()), (0, 0, 0));
        eprintln!(
            "P4-04 camera=200 dropped=199 uplink_peak={peak}/{MAX_QUEUED} audio_peak={MAX_AUDIO_QUEUE} frames=12/{MAX_ITEMS} remaining=0"
        );
    }
}
