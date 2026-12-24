//! Device-local, manual activity on the authenticated VoiceSession stream.
//! Neither CaptureControl nor any inbound event owns a LiveSession capability.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use alia_proto::voice::{
    LiveAction, LiveAudio, LiveFrame, LiveGrant, live_action::Kind, live_frame::Event,
};
use anyhow::{Context, Result, bail, ensure};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{SpeechPipeline, SpeechTask, transport::pcm16_to_le_bytes};
use crate::module::{
    playback_session::{CaptureControlBarrier, PlaybackSession},
    vision::live::{capture, check_jpeg},
};

mod connection;
mod microphone;
mod queue;
pub(super) use connection::{Port, start};
use queue::{Item, Queue};

/// Payload-free snapshot. Grants, actual capture, wire handoff and server
/// admission are separate facts. None of these is a playback receipt.
#[derive(Debug, Default, Clone, Copy)]
pub struct LiveStatus {
    pub connected: bool,
    pub microphone: bool,
    pub camera: bool,
    pub recording: bool,
    pub listening: bool,
    pub capturing: bool,
    pub generation: u64,
    pub turn: u64,
    pub sequence: u64,
    pub admitted: u64,
    pub queued_frames: usize,
    pub queued_bytes: usize,
    pub dropped_video: u64,
    pub max_video_age_ms: u64,
    pub peak_frames: usize,
    pub peak_bytes: usize,
    pub peak_audio_bytes: usize,
    pub audio_gaps: u64,
    pub audio_samples: u64,
    pub max_audio_drift_us: u64,
}

/// Only handed out after authenticated Ready. Dropping this owner cancels
/// transport, sources and playback, even if a producer retains a LiveTurn.
pub struct LiveSession(Arc<Shared>);

/// Per-Begin capability. A delayed callback cannot borrow a replacement grant.
#[derive(Clone)]
pub struct LiveTurn {
    shared: Arc<Shared>,
    id: u64,
}

struct Shared {
    state: Mutex<State>,
    playback: Arc<PlaybackSession>,
    capture: CaptureControlBarrier,
    writer: Notify,
    mic: watch::Sender<Option<Microphone>>,
    keywords: bool,
    camera_idle: Notify,
    cancel: CancellationToken,
    finished: CancellationToken,
}

#[derive(Clone, Copy)]
struct Microphone {
    id: u64,
    local: bool,
}

#[derive(Default)]
struct State {
    origin: Option<Instant>,
    status: LiveStatus,
    queue: Queue,
    active: bool,
    ended: bool,
    supplied: bool,
    held: bool,
    hold_sequence: Option<u64>,
    camera_at: Option<Instant>,
    audio_origin: Option<u64>,
    // Unsent grants and Begin can disappear under revocation. Only actual
    // handoffs consume a wire number. Local capability IDs never roll back.
    wire_turn: u64,
    wire_generation: u64,
    admissions: VecDeque<(u64, Kind)>,
    failed: bool,
}

impl Shared {
    fn new(playback: Arc<PlaybackSession>, cancel: CancellationToken, keywords: bool) -> Self {
        Self {
            state: Mutex::default(),
            playback,
            capture: CaptureControlBarrier::default(),
            writer: Notify::new(),
            mic: watch::channel(None).0,
            keywords,
            camera_idle: Notify::new(),
            cancel,
            finished: CancellationToken::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| {
            self.cancel.cancel();
            e.into_inner()
        })
    }

    fn current(&self) -> Result<MutexGuard<'_, State>> {
        let state = self.lock();
        ensure!(
            state.status.connected && !self.cancel.is_cancelled() && self.capture.is_current(),
            "Live session closed"
        );
        Ok(state)
    }

    fn retire(&self, s: &mut State) -> Result<()> {
        self.mic.send_replace(None);
        s.active = false;
        s.held = false;
        s.hold_sequence = None;
        s.queue.clear(&mut s.status);
        if s.wire_turn > 0 {
            self.playback
                .retire_live_turn(&self.capture, s.wire_turn + 1)
                .inspect_err(|_| self.cancel.cancel())?;
        }
        Ok(())
    }

    fn close(&self) {
        self.cancel.cancel();
        self.mic.send_replace(None);
        let mut s = self.lock();
        s.active = false;
        s.status.connected = false;
        s.status.microphone = false;
        s.status.camera = false;
        s.clear();
    }

    fn push(&self, s: &mut State, event: Event, at: Instant) -> Result<bool> {
        let result = s.queue.push(Item { event, at }, &mut s.status);
        if result.is_err() {
            // Audio loss, user media overflow and control overload never turn
            // into truncated requests. End the connection without replay.
            s.clear();
            self.cancel.cancel();
        }
        self.writer.notify_one();
        result
    }

    fn action(&self, s: &mut State, kind: Kind) -> Result<()> {
        self.push(
            s,
            Event::Action(LiveAction {
                kind: kind as i32,
                ..Default::default()
            }),
            Instant::now(),
        )?;
        Ok(())
    }
}

impl State {
    fn clear(&mut self) {
        self.queue.clear(&mut self.status);
    }
}

impl LiveSession {
    pub fn status(&self) -> LiveStatus {
        let mut status = self.0.lock().status;
        if self.0.cancel.is_cancelled() || !self.0.capture.is_current() {
            status.connected = false;
            status.microphone = false;
            status.camera = false;
        }
        status
    }

    pub async fn closed(&self) {
        self.0.finished.cancelled().await;
    }

    pub async fn close(self) -> Result<()> {
        self.0.close();
        self.closed().await;
        ensure!(
            !self.0.lock().failed,
            "Live connection or device cleanup failed"
        );
        Ok(())
    }

    /// Explicit local consent, including (false, false) for text or a selected
    /// file alone. Any real change invalidates the entire prior activity.
    pub fn set_grants(&self, microphone: bool, camera: bool) -> Result<()> {
        let mut s = self.0.current()?;
        self.grant_locked(&mut s, microphone, camera)
    }

    /// An active voice connection can require a different provider for video.
    /// Return false without disturbing its grant until the user confirms.
    pub fn request_camera(&self, confirm_switch: bool) -> Result<bool> {
        let mut s = self.0.current()?;
        let status = s.status;
        if !confirm_switch && status.microphone && !status.camera && status.turn > 0 {
            return Ok(false);
        }
        self.grant_locked(&mut s, status.microphone, true)?;
        Ok(true)
    }

    fn grant_locked(&self, s: &mut State, microphone: bool, camera: bool) -> Result<()> {
        if s.status.generation > 0 && (s.status.microphone, s.status.camera) == (microphone, camera)
        {
            return Ok(());
        }
        self.0.retire(s)?;
        s.status.generation += 1;
        s.status.microphone = microphone;
        s.status.camera = camera;
        self.0.push(
            s,
            Event::Grant(LiveGrant { microphone, camera }),
            Instant::now(),
        )?;
        Ok(())
    }

    pub fn begin(&self) -> Result<LiveTurn> {
        self.start(Kind::Begin)
    }

    pub fn correct(&self) -> Result<LiveTurn> {
        self.start(Kind::Correct)
    }

    fn start(&self, kind: Kind) -> Result<LiveTurn> {
        let mut s = self.0.current()?;
        ensure!(s.status.generation > 0, "explicit Live grants required");
        ensure!(kind != Kind::Correct || s.active, "no Live turn to correct");
        if s.active {
            ensure!(
                s.ended && s.queue.is_empty(),
                "previous Live input not yet handed off"
            );
            self.0.retire(&mut s)?;
        }
        s.status.turn += 1;
        s.status.audio_samples = 0;
        s.audio_origin = None;
        s.active = true;
        s.ended = false;
        s.supplied = false;
        self.0.action(&mut s, kind)?;
        let id = s.status.turn;
        if s.status.microphone {
            self.0
                .mic
                .send_replace(Some(Microphone { id, local: false }));
        }
        Ok(LiveTurn {
            shared: self.0.clone(),
            id,
        })
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl LiveTurn {
    fn current(&self, media: bool) -> Result<MutexGuard<'_, State>> {
        let s = self.shared.current()?;
        ensure!(
            s.active && s.status.turn == self.id && (!media || !s.ended),
            "Live turn is no longer open"
        );
        Ok(s)
    }

    fn submit(&self, event: Event) -> Result<()> {
        let mut s = self.current(true)?;
        self.shared.push(&mut s, event, Instant::now())?;
        s.supplied = true;
        Ok(())
    }

    pub fn text(&self, value: String) -> Result<()> {
        ensure!(
            !value.trim().is_empty() && value.len() <= 16 * 1024 && !value.contains('\0'),
            "invalid Live text"
        );
        self.submit(Event::Text(value))
    }

    /// One explicit selection. Does not require or grant camera access.
    pub fn image(&self, jpeg: Vec<u8>) -> Result<()> {
        check_jpeg(&jpeg)?;
        self.submit(Event::ImageJpeg(jpeg))
    }

    /// Call on a local camera worker. Capture is invoked only for an authorized
    /// new frame, never for a queued preview. A slow callback cannot hold the
    /// control lock. Revalidate its original capability after the read.
    pub fn camera(&self, fresh: impl FnOnce() -> Result<Vec<u8>>) -> Result<bool> {
        let started = {
            let mut s = self.current(true)?;
            ensure!(s.status.camera, "Live camera not granted");
            if s.status.capturing
                || s.camera_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            {
                s.status.dropped_video += 1;
                return Ok(false);
            }
            s.status.capturing = true;
            *s.camera_at.insert(Instant::now())
        };
        let _owner = CameraOwner(&self.shared);
        let jpeg = fresh()?;
        check_jpeg(&jpeg)?;
        let mut s = self.current(true)?;
        ensure!(s.status.camera, "Live camera revoked");
        if started.elapsed() > queue::VIDEO_AGE {
            s.status.dropped_video += 1;
            return Ok(false);
        }
        self.shared
            .push(&mut s, Event::CameraJpeg(jpeg), Instant::now())
    }

    pub fn capture_camera(&self, index: i32) -> Result<bool> {
        self.camera(|| capture(index))
    }

    pub fn end(&self) -> Result<()> {
        let mut s = self.current(true)?;
        ensure!(
            s.supplied,
            "Live input must include audio, text or an image"
        );
        s.ended = true;
        let listen = s.status.microphone && self.shared.keywords;
        self.shared.mic.send_replace(listen.then_some(Microphone {
            id: self.id,
            local: true,
        }));
        self.shared.action(&mut s, Kind::End)
    }

    /// Only explicit, local controls. Never parse transcripts or ordinary text.
    pub fn command(&self, phrase: &str) -> Result<()> {
        let mut s = self.current(false)?;
        let kind = match phrase {
            "等一下" if !s.held => {
                s.held = true;
                Kind::Hold
            }
            "继续" if s.held && s.hold_sequence.is_some() => {
                s.held = false;
                Kind::Continue
            }
            "停" => {
                let grant = s.queue.pending_grant();
                self.shared.retire(&mut s)?;
                if let Some(grant) = grant {
                    self.shared
                        .push(&mut s, Event::Grant(grant), Instant::now())?;
                }
                Kind::Stop
            }
            _ => bail!("unknown, duplicate or stale Live control"),
        };
        self.shared.action(&mut s, kind)
    }
}

struct CameraOwner<'a>(&'a Shared);
impl Drop for CameraOwner<'_> {
    fn drop(&mut self) {
        self.0.lock().status.capturing = false;
        self.0.camera_idle.notify_one();
    }
}
