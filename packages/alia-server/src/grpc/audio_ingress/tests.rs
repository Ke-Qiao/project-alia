use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alia_proto::audio::AudioChunk;
use async_trait::async_trait;
use futures::stream;
use tokio::sync::broadcast;
use tonic::Code;

use super::*;
use crate::channels::adapter::{ChannelAction, ChannelAdapter, ChannelCapabilities, ChannelTarget};
use crate::module::ModuleLifecycle;
use crate::module::lifecycle::ModuleHealth;

struct TestChannel {
    auth_calls: AtomicUsize,
    reject_after: usize,
}

#[async_trait]
impl ModuleLifecycle for TestChannel {
    fn name(&self) -> &'static str {
        "test-ingress"
    }
    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Healthy
    }
}

#[async_trait]
impl ChannelAdapter for TestChannel {
    fn channel_type(&self) -> &'static str {
        "embedded"
    }
    fn channel_id(&self) -> &str {
        "pi-test"
    }
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::default()
    }
    async fn send_message(&self, _: &ChannelTarget, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    async fn execute_action(&self, action: ChannelAction) -> anyhow::Result<serde_json::Value> {
        assert_eq!(action.name, "verify_audio_ingress_auth");
        assert_eq!(action.params["token"], "test-token");
        let call = self.auth_calls.fetch_add(1, Ordering::SeqCst) + 1;
        anyhow::ensure!(call <= self.reject_after, "binding revoked");
        Ok(serde_json::json!({ "verified": true }))
    }
}

async fn service(
    reject_after: usize,
) -> (
    ServerAudioIngressService,
    broadcast::Receiver<ServerEvent>,
    Arc<TestChannel>,
) {
    let events = EventBus::new(8);
    let receiver = events.subscribe();
    let channels = Arc::new(ChannelRegistry::new());
    let channel = Arc::new(TestChannel {
        auth_calls: AtomicUsize::new(0),
        reject_after,
    });
    channels.register(channel.clone()).await.unwrap();
    (
        ServerAudioIngressService::new(events, channels, "embedded"),
        receiver,
        channel,
    )
}

fn frame(sequence: u64, bytes: usize) -> CapturedAudioChunk {
    CapturedAudioChunk {
        chunk: Some(AudioChunk {
            opus_data: vec![7; bytes],
            sequence,
            timestamp_us: sequence * 100_000,
            encoding: ProtoAudioEncoding::PcmS16le as i32,
            ..Default::default()
        }),
        channel_id: "pi-test".to_string(),
        user_id: "test-user".to_string(),
        sample_rate: 16_000,
        channels: 1,
    }
}

fn request<S>(stream: S) -> Request<S> {
    let mut request = Request::new(stream);
    request
        .metadata_mut()
        .insert("authorization", "Bearer test-token".parse().unwrap());
    request
        .metadata_mut()
        .insert(CHANNEL_ID_METADATA, "pi-test".parse().unwrap());
    request
}

async fn receive(
    frames: Vec<CapturedAudioChunk>,
    limits: CaptureLimits,
) -> (
    Result<Response<AudioUploadResponse>, Status>,
    broadcast::Receiver<ServerEvent>,
) {
    let (service, receiver, _) = service(usize::MAX).await;
    let result = service
        .receive_captured_audio(request(stream::iter(frames.into_iter().map(Ok))), limits)
        .await;
    (result, receiver)
}

fn assert_not_published(receiver: &mut broadcast::Receiver<ServerEvent>) {
    assert!(
        receiver.try_recv().is_err(),
        "rejected audio reached the pipeline"
    );
}

#[tokio::test]
async fn normal_long_capture_preserves_audio_and_authenticates_twice_not_per_frame() {
    let (service, mut receiver, channel) = service(usize::MAX).await;
    // Sixty seconds in the same 100 ms PCM chunks emitted by the embedded sender.
    let frames = (0..600).map(|sequence| Ok(frame(sequence, 3200)));
    let result = service
        .receive_captured_audio(request(stream::iter(frames)), CAPTURE_LIMITS)
        .await
        .unwrap();
    assert!(result.into_inner().accepted);
    assert_eq!(channel.auth_calls.load(Ordering::SeqCst), 2);
    let ServerEvent::ChannelInput(ChannelEvent::AudioInput {
        channel_id,
        user_id,
        audio,
    }) = receiver.try_recv().unwrap()
    else {
        panic!("expected one audio input")
    };
    assert_eq!(channel_id, "pi-test");
    assert_eq!(user_id, "test-user");
    assert_eq!(audio.data, vec![7; 600 * 3200]);
    assert_eq!(audio.sample_rate, 16_000);
    assert_eq!(audio.channels, 1);
    assert_eq!(audio.format, AudioFormat::Pcm16);
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn byte_and_frame_count_limits_accept_the_boundary_and_reject_the_next_chunk() {
    let limits = CaptureLimits {
        frame_bytes: 4,
        total_bytes: 8,
        frame_count: 2,
        ..CAPTURE_LIMITS
    };
    let (result, mut receiver) = receive(vec![frame(0, 4), frame(1, 4)], limits).await;
    assert!(result.unwrap().into_inner().accepted);
    assert!(receiver.try_recv().is_ok());
    for (frames, limits, message) in [
        (vec![frame(0, 6)], limits, "frame byte limit"),
        (
            vec![frame(0, 4), frame(1, 4), frame(2, 2)],
            CaptureLimits {
                frame_count: 3,
                ..limits
            },
            "total byte limit",
        ),
        (
            vec![frame(0, 2), frame(1, 2), frame(2, 2)],
            limits,
            "frame limit",
        ),
    ] {
        let (result, mut receiver) = receive(frames, limits).await;
        let error = result.unwrap_err();
        assert_eq!(error.code(), Code::ResourceExhausted);
        assert!(error.message().contains(message), "{error}");
        assert_not_published(&mut receiver);
    }
}

#[tokio::test]
async fn pcm_duration_boundary_is_enforced_without_treating_opus_as_pcm() {
    let limits = CaptureLimits {
        pcm_duration: Duration::from_secs(1),
        ..CAPTURE_LIMITS
    };
    let (result, _) = receive(vec![frame(0, 32_000)], limits).await;
    assert!(result.is_ok());
    let (result, mut receiver) = receive(vec![frame(0, 32_002)], limits).await;
    assert_eq!(result.unwrap_err().code(), Code::ResourceExhausted);
    assert_not_published(&mut receiver);
    let mut opus = frame(0, 32_002);
    opus.chunk.as_mut().unwrap().encoding = ProtoAudioEncoding::Opus as i32;
    assert!(receive(vec![opus], limits).await.0.is_ok());
}

#[tokio::test]
async fn changing_metadata_or_invalid_audio_is_rejected_before_publication() {
    let mut cases = Vec::new();
    let mut changed = frame(1, 4);
    changed.user_id = "other-user".to_string();
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.sample_rate = 24_000;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.channels = 2;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.chunk.as_mut().unwrap().encoding = ProtoAudioEncoding::Opus as i32;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.chunk.as_mut().unwrap().encoding = 100;
    cases.push(changed);
    cases.push(frame(0, 4));
    cases.push(frame(2, 4));
    cases.push(frame(1, 3));
    cases.push(frame(1, 0));
    let mut changed = frame(1, 4);
    changed.chunk = None;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.channels = 65_537;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.sample_rate = 96_000;
    cases.push(changed);
    let mut changed = frame(1, 4);
    changed.user_id = "u".repeat(MAX_ID_BYTES + 1);
    cases.push(changed);
    for changed in cases {
        let (result, mut receiver) = receive(vec![frame(0, 4), changed], CAPTURE_LIMITS).await;
        assert_eq!(result.unwrap_err().code(), Code::InvalidArgument);
        assert_not_published(&mut receiver);
    }
    let (result, mut receiver) = receive(Vec::new(), CAPTURE_LIMITS).await;
    assert_eq!(result.unwrap_err().code(), Code::InvalidArgument);
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn channel_identity_cannot_change_mid_stream() {
    let mut changed = frame(1, 4);
    changed.channel_id = "another-device".to_string();
    let (result, mut receiver) = receive(vec![frame(0, 4), changed], CAPTURE_LIMITS).await;
    assert_eq!(result.unwrap_err().code(), Code::PermissionDenied);
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn omitted_legacy_metadata_uses_stable_defaults_and_a_channel_alias_is_resolved_once() {
    let mut first = frame(0, 4);
    first.user_id.clear();
    first.sample_rate = 0;
    first.channels = 0;
    first.channel_id = "embedded".to_string();
    let mut second = first.clone();
    second.chunk.as_mut().unwrap().sequence = 1;
    let (result, mut receiver) = receive(vec![first, second], CAPTURE_LIMITS).await;
    assert!(result.is_ok());
    let ServerEvent::ChannelInput(ChannelEvent::AudioInput { user_id, audio, .. }) =
        receiver.try_recv().unwrap()
    else {
        panic!("expected audio")
    };
    assert_eq!(user_id, "embedded-user");
    assert_eq!(audio.sample_rate, 16_000);
    assert_eq!(audio.channels, 1);
}

struct DropMarker(Arc<AtomicBool>);
impl Drop for DropMarker {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn idle_timeout_cancels_and_drops_the_partial_stream_without_publication() {
    let (service, mut receiver, _) = service(usize::MAX).await;
    let dropped = Arc::new(AtomicBool::new(false));
    let marker = DropMarker(dropped.clone());
    let stream = Box::pin(async_stream::stream! {
        let _marker = marker;
        yield Ok(frame(0, 4));
        std::future::pending::<()>().await;
    });
    let result = service
        .receive_captured_audio(
            request(stream),
            CaptureLimits {
                idle_timeout: Duration::from_millis(20),
                ..CAPTURE_LIMITS
            },
        )
        .await;
    let error = result.unwrap_err();
    assert_eq!(error.code(), Code::DeadlineExceeded);
    assert!(error.message().contains("idle timeout"));
    assert!(dropped.load(Ordering::SeqCst));
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn total_upload_timeout_cancels_a_stream_that_keeps_sending_frames() {
    let (service, mut receiver, _) = service(usize::MAX).await;
    let dropped = Arc::new(AtomicBool::new(false));
    let marker = DropMarker(dropped.clone());
    let stream = Box::pin(async_stream::stream! {
        let _marker = marker;
        for sequence in 0..100 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            yield Ok(frame(sequence, 4));
        }
    });
    let limits = CaptureLimits {
        upload_duration: Duration::from_millis(25),
        idle_timeout: Duration::from_millis(100),
        ..CAPTURE_LIMITS
    };
    let result = service
        .receive_captured_audio(request(stream), limits)
        .await;
    let error = result.unwrap_err();
    assert_eq!(error.code(), Code::DeadlineExceeded);
    assert!(error.message().contains("upload duration"));
    assert!(dropped.load(Ordering::SeqCst));
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn revoked_authentication_at_completion_prevents_buffered_audio_publication() {
    let (service, mut receiver, channel) = service(1).await;
    let result = service
        .receive_captured_audio(request(stream::iter([Ok(frame(0, 4))])), CAPTURE_LIMITS)
        .await;
    assert_eq!(result.unwrap_err().code(), Code::Unauthenticated);
    assert_eq!(channel.auth_calls.load(Ordering::SeqCst), 2);
    assert_not_published(&mut receiver);
}

#[tokio::test]
async fn longer_streams_reauthenticate_on_a_timer() {
    let (service, mut receiver, channel) = service(usize::MAX).await;
    let stream = Box::pin(async_stream::stream! {
        yield Ok(frame(0, 4));
        tokio::time::sleep(Duration::from_millis(10)).await;
        yield Ok(frame(1, 4));
    });
    let limits = CaptureLimits {
        reauthenticate_interval: Duration::from_millis(5),
        ..CAPTURE_LIMITS
    };
    assert!(
        service
            .receive_captured_audio(request(stream), limits)
            .await
            .is_ok()
    );
    assert_eq!(channel.auth_calls.load(Ordering::SeqCst), 3);
    assert!(receiver.try_recv().is_ok());
}

#[tokio::test]
async fn transport_cancellation_keeps_its_grpc_status_and_discards_partial_audio() {
    let (service, mut receiver, _) = service(usize::MAX).await;
    let stream = stream::iter([Ok(frame(0, 4)), Err(Status::cancelled("client cancelled"))]);
    let error = service
        .receive_captured_audio(request(stream), CAPTURE_LIMITS)
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::Cancelled);
    assert_not_published(&mut receiver);
}
