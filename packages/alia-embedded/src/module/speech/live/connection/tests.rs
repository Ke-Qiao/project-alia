use super::*;
use crate::{
    module::{
        context::{AudioBus, AudioFrame},
        lifecycle::ModuleLifecycle,
        noop::NoopAudioPlayback,
        speech::duplex::CaptureClock,
        traits::{AudioCaptureBackend, WakeWordEngine, WakeWordEvent, WakeWordSource},
    },
    storage::EmbeddedStore,
};
use alia_proto::voice::SessionReady;
use futures::{Stream, StreamExt};
use std::{
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Device {
    _directory: tempfile::TempDir,
    owner: Owner,
    session: LiveSession,
    stream: Pin<Box<dyn Stream<Item = DeviceFrame> + Send>>,
}

impl Device {
    async fn new(keywords: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = EmbeddedStore::open(directory.path().join("state.sqlite"))
            .await
            .unwrap();
        let binding = Arc::new(BindingManager::new(store, 3, 60));
        binding
            .seed_dev_binding("test", "test", "http://127.0.0.1:10000")
            .await
            .unwrap();
        let owner = Owner {
            boot: Uuid::new_v4().to_string(),
            channel: Uuid::new_v4().to_string(),
            key: directory.path().join("unused"),
            device: "synthetic".into(),
            binding,
        };
        let playback = Arc::new(PlaybackSession::new(Arc::new(NoopAudioPlayback)));
        let shared = Arc::new(Shared::new(playback, CancellationToken::new(), keywords));
        let session = LiveSession(shared.clone());
        let mut stream = Box::pin(
            owner
                .clone()
                .outgoing(owner.binding.status().await, shared.clone()),
        );
        let open = stream.next().await.unwrap();
        assert!(
            matches!(open.payload,Some(Payload::Open(o)) if o.live && !o.initiative_admission && !o.dialogue_tasks)
        );
        assert!(session.set_grants(true, true).is_err());
        assert!(futures::poll!(stream.next()).is_pending());
        let mut event = SessionEvent {
            device_boot_id: owner.boot.clone(),
            generation_epoch: 1,
            session_id: Uuid::new_v4().to_string(),
            payload: Some(session_event::Payload::Ready(SessionReady {
                software_hold: true,
                protocol_version: VOICE_CONTRACT_VERSION,
                max_hold_ms: MAX_HOLD_MS,
                sample_rate_hz: 16000,
                channels: 1,
                max_frame_samples: 1600,
                ..Default::default()
            })),
        };
        assert!(owner.activate(&shared, event.clone()).is_err());
        let Some(session_event::Payload::Ready(ref mut ready)) = event.payload else {
            unreachable!()
        };
        ready.live = true;
        owner.activate(&shared, event).unwrap();
        assert!(session.begin().is_err());
        Self {
            _directory: directory,
            owner,
            session,
            stream,
        }
    }

    async fn sent(&mut self) -> LiveFrame {
        let seq = self.session.status().sequence;
        let Some(Payload::Live(frame)) =
            tokio::time::timeout(Duration::from_secs(1), self.stream.next())
                .await
                .unwrap()
                .unwrap()
                .payload
        else {
            panic!("expected Live");
        };
        assert_eq!(frame.sequence, seq + 1);
        frame
    }

    async fn action(&mut self, kind: Kind) -> (u64, u64) {
        let frame = self.sent().await;
        let Some(Event::Action(action)) = frame.event else {
            panic!("expected Live action");
        };
        assert_eq!(action.kind(), kind);
        assert_eq!(action.through_sequence, frame.sequence);
        (frame.sequence, action.hold_sequence)
    }

    async fn begin(&mut self, microphone: bool, camera: bool) -> LiveTurn {
        self.session.set_grants(microphone, camera).unwrap();
        let turn = self.session.begin().unwrap();
        assert!(
            matches!(self.sent().await.event,Some(Event::Grant(g)) if (g.microphone,g.camera)==(microphone,camera))
        );
        self.action(Kind::Begin).await;
        turn
    }
}

// Header-only synthetic fixtures exercise the device envelope and SOF limits.
// Full valid media and provider decoding are tested at the server boundary.
fn header(n: usize, marker: u8) -> Vec<u8> {
    let mut data = vec![0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0, 1, 0, 1, 1];
    data.resize(n - 2, marker);
    data.extend_from_slice(&[0xff, 0xd9]);
    data
}
fn audio(offset: u64, marker: i16) -> AudioFrame {
    AudioFrame {
        pcm: vec![marker; 1600],
        sample_rate: 16000,
        timestamp_us: offset * 100_000,
        timing: None,
    }
}

#[tokio::test]
async fn p4_08_camera_request_keeps_voice_and_never_captures_before_switch() {
    let mut d = Device::new(false).await;
    let voice = d.begin(true, false).await;
    let generation = d.session.status().generation;
    assert!(!d.session.request_camera(false).unwrap());
    assert_eq!(d.session.status().generation, generation);
    assert!(
        voice
            .camera(|| panic!("opened before confirmation"))
            .is_err()
    );
    assert!(futures::poll!(d.stream.next()).is_pending());
    voice
        .audio(audio(0, 1), &mut CaptureClock::default())
        .unwrap();
    assert!(matches!(d.sent().await.event, Some(Event::Audio(_))));

    assert!(d.session.request_camera(true).unwrap());
    assert_eq!(d.session.status().generation, generation + 1);
    assert!(matches!(d.sent().await.event, Some(Event::Grant(g)) if g.microphone && g.camera));
    let av = d.session.begin().unwrap();
    d.action(Kind::Begin).await;
    assert!(voice.camera(|| panic!("stale camera")).is_err());
    assert!(av.camera(|| Ok(header(128, 2))).unwrap());
    assert!(
        matches!(d.sent().await.event, Some(Event::CameraJpeg(data)) if data == header(128, 2))
    );
    assert!(futures::poll!(d.stream.next()).is_pending());
}

#[tokio::test]
async fn p4_06_original_consent_blocks_late_media_and_rebinding_at_writer() {
    let (mut a, mut b) = tokio::join!(Device::new(false), Device::new(false));
    let first = a.begin(true, false).await;
    let other = b.begin(false, true).await;
    assert!(first.camera(|| panic!("ungranted camera opened")).is_err());
    let mut clock = CaptureClock::default();
    first.audio(audio(0, 1), &mut clock).unwrap();
    assert!(
        matches!(a.sent().await.event,Some(Event::Audio(frame)) if frame.sample_offset==0 && frame.pcm_s16le.len()==3200)
    );
    first.audio(audio(1, 2), &mut clock).unwrap();
    first.image(header(256, 1)).unwrap();
    let camera = a.begin(false, true).await;
    assert!(first.audio(audio(2, 3), &mut clock).is_err());
    assert!(first.text("late".into()).is_err());
    assert!(other.camera(|| Ok(header(128, 2))).unwrap());
    let late = camera.camera(|| {
        assert!(a.session.status().capturing);
        a.session.set_grants(false, false)?;
        Ok(header(256, 3))
    });
    assert!(late.is_err());
    assert!(!a.session.status().capturing);
    assert!(matches!(a.sent().await.event,Some(Event::Grant(g)) if !g.microphone && !g.camera));
    assert!(futures::poll!(a.stream.next()).is_pending());
    let text = a.session.begin().unwrap();
    text.image(header(512, 4)).unwrap();
    text.text("selected".into()).unwrap();
    text.end().unwrap();
    assert!(text.end().is_err());
    a.action(Kind::Begin).await;
    assert!(matches!(a.sent().await.event, Some(Event::ImageJpeg(_))));
    assert!(matches!(a.sent().await.event, Some(Event::Text(_))));
    a.owner
        .binding
        .seed_dev_binding("test", "test", "http://127.0.0.1:10000")
        .await
        .unwrap();
    assert!(a.stream.next().await.is_none());
    assert!(!a.session.status().connected);
    assert!(matches!(b.sent().await.event,Some(Event::CameraJpeg(data)) if data.len()==128));
    assert!(other.end().is_err());
    other.text("independent".into()).unwrap();
    other.end().unwrap();
    assert!(matches!(b.sent().await.event, Some(Event::Text(_))));
    b.action(Kind::End).await;
    let fresh = Device::new(false).await;
    let s = fresh.session.status();
    assert!(!s.microphone && !s.camera);
    assert_eq!((s.sequence, s.queued_bytes, s.generation), (0, 0, 0));
    assert!(camera.camera(|| panic!("stale callback")).is_err());
}

#[tokio::test]
async fn p4_04_backpressured_production_writer_bounds_video_pcm_and_prioritizes_control() {
    let mut d = Device::new(false).await;
    tokio::time::pause();
    let turn = d.begin(true, true).await;
    assert!(turn.camera(|| Ok(header(512 * 1024, 1))).unwrap());
    for _ in 0..120 {
        assert!(!turn.camera(|| panic!("throttle before capture")).unwrap());
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(turn.camera(|| Ok(header(512 * 1024, 2))).unwrap());
    tokio::time::advance(Duration::from_millis(250)).await;
    assert!(matches!(d.sent().await.event,Some(Event::CameraJpeg(data)) if data[12]==2));
    let mut clock = CaptureClock::default();
    for n in 0..10 {
        turn.audio(audio(n, 1), &mut clock).unwrap();
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    assert!(turn.camera(|| Ok(header(512 * 1024, 3))).unwrap());
    turn.image(header(512 * 1024, 4)).unwrap();
    for _ in 0..37 {
        turn.text("x".into()).unwrap();
    }
    let before = d.session.status();
    assert_eq!(
        (
            before.queued_frames,
            before.peak_audio_bytes,
            before.dropped_video
        ),
        (48, 32_000, 122)
    );
    assert_eq!(before.max_video_age_ms, 250);
    assert!(before.peak_bytes <= 1024 * 1024);
    turn.command("等一下").unwrap();
    let (hold, _) = d.action(Kind::Hold).await;
    turn.command("继续").unwrap();
    assert_eq!(d.action(Kind::Continue).await.1, hold);
    assert!(turn.command("继续").is_err());
    turn.command("停").unwrap();
    assert!(!d.session.status().recording);
    d.action(Kind::Stop).await;
    assert!(turn.end().is_err());
    let after = d.session.status();
    assert_eq!((after.queued_frames, after.queued_bytes), (0, 0));
    assert!(futures::poll!(d.stream.next()).is_pending());
    eprintln!(
        "P4-04 blocked handoff drops={} max_video_age_ms={} peak_frames={} peak_bytes={} peak_pcm={} released_frames={} residual_bytes={}",
        after.dropped_video,
        after.max_video_age_ms,
        after.peak_frames,
        after.peak_bytes,
        after.peak_audio_bytes,
        before.queued_frames,
        after.queued_bytes
    );
}

#[tokio::test]
async fn p4_04_timeout_or_audio_loss_never_yields_a_partial_request() {
    let (mut a, mut b) = tokio::join!(Device::new(false), Device::new(false));
    tokio::time::pause();
    let t = a.begin(false, true).await;
    t.camera(|| Ok(header(1024, 2))).unwrap();
    tokio::time::advance(Duration::from_millis(800)).await;
    assert!(futures::poll!(a.stream.next()).is_pending());
    assert_eq!(a.session.status().dropped_video, 1);
    t.command("等一下").unwrap();
    tokio::time::advance(Duration::from_millis(501)).await;
    assert!(a.stream.next().await.is_none());
    assert!(!a.session.status().connected);
    let t = b.begin(true, false).await;
    let mut clock = CaptureClock::default();
    for n in 0..10 {
        t.audio(audio(n, 1), &mut clock).unwrap();
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    assert!(t.audio(audio(10, 2), &mut clock).is_err());
    assert!(b.stream.next().await.is_none());
    let end = b.session.status();
    assert_eq!(
        (end.audio_gaps, end.queued_bytes, end.peak_audio_bytes),
        (1, 0, 32_000)
    );
}

struct Input {
    opened: mpsc::Sender<AudioBus>,
    stops: AtomicUsize,
    checks: AtomicUsize,
    resets: AtomicUsize,
}

#[tonic::async_trait]
impl ModuleLifecycle for Input {
    fn name(&self) -> &'static str {
        "live_synthetic_input"
    }
}
impl AudioCaptureBackend for Input {
    fn start_capture(&self, bus: &AudioBus) -> Result<()> {
        self.opened.try_send(bus.clone())?;
        Ok(())
    }
    fn stop_capture(&self) -> Result<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn is_available(&self) -> bool {
        true
    }
}
impl WakeWordEngine for Input {
    fn reset(&self) -> Result<()> {
        self.resets.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn detect(&self, pcm: &[i16]) -> Option<WakeWordEvent> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        Some(WakeWordEvent {
            keyword: match pcm[0] {
                1 | 2 => "等一下",
                3 => "继续",
                4 => "停",
                _ => "等一下吧",
            }
            .into(),
            timestamp_us: 0,
            source: if pcm[0] == 1 {
                WakeWordSource::R1 {
                    message_id: 1,
                    angle_deg: None,
                    beam: None,
                }
            } else {
                WakeWordSource::Local
            },
        })
    }
}

#[tokio::test]
async fn p4_02_local_keywords_after_end_do_not_upload_control_audio() {
    let mut d = Device::new(true).await;
    let (opened, mut mic) = mpsc::channel(2);
    let input = Arc::new(Input {
        opened,
        stops: 0.into(),
        checks: 0.into(),
        resets: 0.into(),
    });
    let worker = tokio::spawn(microphone::run(
        d.session.0.clone(),
        d.owner.boot.parse().unwrap(),
        Some(input.clone()),
        Some(input.clone()),
    ));
    let run = async {
        assert!(mic.try_recv().is_err());
        let turn = d.begin(true, false).await;
        let voice = mic.recv().await.unwrap();
        voice.publish(audio(0, 2));
        assert!(matches!(d.sent().await.event, Some(Event::Audio(_))));
        assert_eq!(input.checks.load(Ordering::SeqCst), 0);
        turn.end().unwrap();
        d.action(Kind::End).await;
        let controls = mic.recv().await.unwrap();
        voice.publish(audio(1, 2));
        controls.publish(audio(0, 1));
        controls.publish(audio(1, 0));
        controls.publish(audio(2, 2));
        let (hold, _) = d.action(Kind::Hold).await;
        assert_eq!(input.checks.load(Ordering::SeqCst), 3);
        controls.publish(audio(3, 3));
        assert_eq!(d.action(Kind::Continue).await.1, hold);
        controls.publish(audio(4, 4));
        d.action(Kind::Stop).await;
        controls.publish(audio(5, 3));
        d.session.0.close();
        worker.await.unwrap().unwrap();
        assert_eq!(input.checks.load(Ordering::SeqCst), 5);
        assert_eq!(input.stops.load(Ordering::SeqCst), 2);
        assert_eq!(input.resets.load(Ordering::SeqCst), 2);
        assert_eq!(d.session.status().audio_samples, 1600);
        assert!(!d.session.status().listening);
        assert!(d.stream.next().await.is_none());
    };
    tokio::time::timeout(Duration::from_secs(3), run)
        .await
        .unwrap();
}

#[tokio::test]
async fn p4_04_seeded_writer_interleaves_frames_controls_and_close() {
    use rand::{Rng, SeedableRng, rngs::StdRng};
    const SEED: u64 = 0xa114_0406;
    let mut rng = StdRng::seed_from_u64(SEED);
    let mut d = Device::new(false).await;
    tokio::time::pause();
    let turn = d.begin(true, true).await;
    let mut held = None;
    let mut clock = CaptureClock::default();
    let mut handed_audio = 0;
    let mut sent_video = 0;
    let mut previous_clock = 0;
    for step in 0..96 {
        turn.audio(audio(step, 1), &mut clock).unwrap();
        for _ in 0..rng.random_range(1..=10) {
            turn.camera(|| Ok(header(64, step as u8))).unwrap();
        }
        if rng.random_bool(0.25) {
            match held.take() {
                Some(seq) => {
                    turn.command("继续").unwrap();
                    assert_eq!(
                        d.action(Kind::Continue).await.1,
                        seq,
                        "seed={SEED} prefix={step}"
                    );
                }
                None => {
                    turn.command("等一下").unwrap();
                    held = Some(d.action(Kind::Hold).await.0);
                }
            }
        }
        // Deliberately stop polling the real request stream between bursts.
        if rng.random_bool(0.3) || d.session.status().queued_frames >= 8 {
            while d.session.status().queued_frames > 0 {
                let frame = d.sent().await;
                assert!(
                    frame.captured_us >= previous_clock,
                    "seed={SEED} prefix={step}"
                );
                previous_clock = frame.captured_us;
                match frame.event {
                    Some(Event::Audio(a)) => {
                        assert_eq!(a.sample_offset, handed_audio, "seed={SEED} prefix={step}");
                        handed_audio += 1600;
                    }
                    Some(Event::CameraJpeg(_)) => sent_video += 1,
                    _ => panic!("unexpected payload seed={SEED} prefix={step}"),
                }
            }
        }
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    turn.command("停").unwrap();
    d.action(Kind::Stop).await;
    d.session.0.close();
    assert!(d.stream.next().await.is_none());
    let s = d.session.status();
    assert!(sent_video > 0 && sent_video <= 10 && s.max_video_age_ms <= 750);
    assert!(s.peak_audio_bytes <= 32000 && s.peak_frames <= 64 && s.peak_bytes <= 1_048_576);
    assert_eq!(
        (
            s.queued_frames,
            s.queued_bytes,
            s.audio_gaps,
            s.max_audio_drift_us
        ),
        (0, 0, 0, 0)
    );
    eprintln!(
        "P4-04 seed={SEED:#x} steps=96 video={sent_video} dropped={} max_age_ms={} peak_frames={} peak_bytes={} residual_bytes={}",
        s.dropped_video, s.max_video_age_ms, s.peak_frames, s.peak_bytes, s.queued_bytes
    );
}

#[tokio::test]
async fn p4_06_end_without_keyword_plan_stops_capture_and_next_turn_has_a_fresh_bus() {
    let mut d = Device::new(false).await;
    let (opened, mut mic) = mpsc::channel(2);
    let input = Arc::new(Input {
        opened,
        stops: 0.into(),
        checks: 0.into(),
        resets: 0.into(),
    });
    let worker = tokio::spawn(microphone::run(
        d.session.0.clone(),
        d.owner.boot.parse().unwrap(),
        Some(input.clone()),
        None,
    ));
    let run = async {
        d.session.set_grants(true, false).unwrap();
        tokio::task::yield_now().await;
        assert!(mic.try_recv().is_err());
        let turn = d.begin(true, false).await;
        let voice = mic.recv().await.unwrap();
        voice.publish(audio(0, 1));
        assert!(matches!(d.sent().await.event, Some(Event::Audio(_))));
        turn.end().unwrap();
        d.action(Kind::End).await;
        while input.stops.load(Ordering::SeqCst) < 1 {
            tokio::task::yield_now().await;
        }
        assert!(!d.session.status().listening);
        assert!(mic.try_recv().is_err());
        let next = d.session.begin().unwrap();
        d.action(Kind::Begin).await;
        let fresh = mic.recv().await.unwrap();
        voice.publish(audio(1, 2));
        fresh.publish(audio(0, 3));
        assert!(
            matches!(d.sent().await.event,Some(Event::Audio(a)) if a.sample_offset==0 && a.pcm_s16le[0]==3)
        );
        d.session.set_grants(false, false).unwrap();
        assert!(!d.session.status().microphone);
        assert!(next.end().is_err());
        while input.stops.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        fresh.publish(audio(1, 4));
        assert!(matches!(d.sent().await.event,Some(Event::Grant(g)) if !g.microphone && !g.camera));
        d.session.0.close();
        worker.await.unwrap().unwrap();
        assert_eq!(input.checks.load(Ordering::SeqCst), 0);
        assert_eq!(input.resets.load(Ordering::SeqCst), 0);
        assert_eq!(input.stops.load(Ordering::SeqCst), 2);
        assert_eq!(d.session.status().queued_bytes, 0);
        assert!(d.stream.next().await.is_none());
    };
    tokio::time::timeout(Duration::from_secs(3), run)
        .await
        .unwrap();
}
