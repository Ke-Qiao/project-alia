use super::*;
use crate::modules::delivery::audio::AudioBuffer;

// These transport-only tests inject the already-admitted binding. The paired
// duplex_playback integration suite exercises its actual SQL/device registration.
fn binding(scope: VoiceScope) -> alia_core::output_control::OutputBinding {
    alia_core::output_control::OutputBinding {
        scope,
        response_id: uuid::Uuid::new_v4(),
        context_id: uuid::Uuid::new_v4(),
        server_instance_id: uuid::Uuid::new_v4(),
        initiative_capture: None,
    }
}

#[test]
fn decoder_copy_limits_include_an_incomplete_native_frame() {
    use crate::modules::delivery::audio::MAX_PCM_PAYLOAD_BYTES;
    let payload = |data| AudioPayload {
        source: AudioSource::Tts,
        data: AudioBuffer::input(data),
        sample_rate: 24_000,
        channels: 1,
        format: AudioFormat::Pcm16,
    };
    let mut decoder = PcmDecoder::default();
    assert!(decoder.push(payload(vec![1])).unwrap().is_empty());
    let capacity = decoder.pending.capacity();
    let error = decoder
        .push(payload(vec![0; MAX_PCM_PAYLOAD_BYTES]))
        .unwrap_err();
    assert!(error.to_string().contains("decoder workspace exceeds"));
    assert_eq!(decoder.pending, [1]);
    assert_eq!(decoder.pending.capacity(), capacity);
    let mut fresh = PcmDecoder::default();
    assert!(
        fresh
            .push(payload(vec![0; MAX_PCM_PAYLOAD_BYTES + 1]))
            .is_err()
    );
    assert_eq!(fresh.pending.capacity(), 0);
    assert_eq!(
        fresh
            .push(payload(vec![0; MAX_PCM_PAYLOAD_BYTES]))
            .unwrap()
            .len(),
        MAX_PCM_PAYLOAD_BYTES
    );
    fresh.finish().unwrap();
}

#[derive(Default)]
struct TestObserver;
#[async_trait::async_trait]
impl PlaybackObserver for TestObserver {
    async fn start(&self, _: u32, _: u16) -> Result<()> {
        Ok(())
    }
    async fn offered(&self, _: u64) -> Result<()> {
        Ok(())
    }
    async fn progress(&self, _: PlaybackProgress) -> Result<()> {
        Ok(())
    }
}
fn identity(scope: VoiceScope, sequence: u64) -> PlaybackIdentity {
    PlaybackIdentity {
        scope,
        playback_id: uuid::Uuid::new_v4(),
        playback_sequence: sequence,
    }
}

fn wav(rate: u32, pcm: &[i16], declared: bool) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36 + pcm.len() as u32 * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(if declared { pcm.len() as u32 * 2 } else { 0 }).to_le_bytes());
    bytes.extend(pcm.iter().flat_map(|sample| sample.to_le_bytes()));
    bytes
}

#[test]
fn native_wav_requires_a_complete_pcm16_mono_reply_with_exact_lengths() {
    use crate::modules::delivery::audio::{
        MAX_ENCODED_PAYLOAD_BYTES, pcm16_wav, validate_native_wav,
    };
    let samples = [0, i16::MIN, i16::MAX, 1];
    let bytes = wav(16_000, &samples, true);
    assert_eq!(validate_native_wav(&bytes).unwrap(), 4);
    let payload = |bytes: Vec<u8>| AudioPayload {
        source: AudioSource::Native,
        data: AudioBuffer::input(bytes),
        sample_rate: 16_000,
        channels: 1,
        format: AudioFormat::Wav,
    };
    let mut decoder = PcmDecoder::default();
    assert_eq!(decoder.push(payload(bytes.clone())).unwrap(), bytes[44..]);
    decoder.finish().unwrap();
    assert!(
        decoder.push(payload(bytes.clone())).is_err(),
        "second terminal"
    );
    for length in 0..bytes.len() {
        assert!(validate_native_wav(&bytes[..length]).is_err());
    }
    for field in [0, 4, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36, 40] {
        let mut broken = bytes.clone();
        broken[field] ^= 1;
        assert!(
            PcmDecoder::default().push(payload(broken)).is_err(),
            "field {field}"
        );
    }
    let mut stereo = bytes.clone();
    stereo[22..24].copy_from_slice(&2_u16.to_le_bytes());
    stereo[28..32].copy_from_slice(&64_000_u32.to_le_bytes());
    stereo[32..34].copy_from_slice(&4_u16.to_le_bytes());
    assert_eq!(pcm16_wav(&stereo).unwrap(), (44..52, 16_000, 2));
    for invalid in [
        stereo,
        wav(24_000, &samples, true),
        wav(16_000, &samples, false),
        wav(16_000, &[], true),
    ] {
        assert!(PcmDecoder::default().push(payload(invalid)).is_err());
    }
    for format in [AudioFormat::Pcm16, AudioFormat::Opus] {
        let mut bad = payload(bytes.clone());
        bad.format = format;
        assert!(PcmDecoder::default().push(bad).is_err());
    }
    let mut maximum = wav(16_000, &vec![0; (MAX_ENCODED_PAYLOAD_BYTES - 44) / 2], true);
    assert_eq!(maximum.len(), MAX_ENCODED_PAYLOAD_BYTES);
    assert_eq!(
        PcmDecoder::default()
            .push(payload(maximum.clone()))
            .unwrap()
            .len(),
        MAX_ENCODED_PAYLOAD_BYTES - 44
    );
    maximum.push(0);
    assert!(
        PcmDecoder::default()
            .push(payload(maximum))
            .unwrap_err()
            .to_string()
            .contains("1 MiB")
    );
}

#[tokio::test]
async fn native_decode_cancellation_releases_original_credit_before_start_and_forbids_late_frames()
{
    use crate::modules::delivery::audio::ResponseAudioBudget;
    for cancel_during_decode in [false, true] {
        let identity = delivery_identity();
        let original = binding(identity.scope);
        let budget = ResponseAudioBudget::for_response(original.response_id).unwrap();
        let bytes = wav(16_000, &[2, 3, -5, 7], true);
        let audio = budget.copy_from_slice(&bytes).await.unwrap();
        let stream = Box::pin(futures::stream::iter([Ok(AudioPayload {
            source: AudioSource::Native,
            data: audio.into_buffer(),
            sample_rate: 16_000,
            channels: 1,
            format: AudioFormat::Wav,
        })]));
        let (tx, mut rx) = mpsc::channel(4);
        let (ack, ready) = oneshot::channel();
        let (start, mut started) = oneshot::channel();
        let cancel = CancellationToken::new();
        let offered = Arc::new(AtomicU64::new(0));
        let end = Arc::new(AtomicBool::new(false));
        let mut task = Box::pin(produce(
            stream,
            tx,
            identity,
            original,
            offered.clone(),
            Arc::new(TestObserver),
            ready,
            start,
            cancel.clone(),
            end.clone(),
        ));
        // Poll through ingestion to the decoder's cooperative boundary.
        assert!(futures::poll!(task.as_mut()).is_pending());
        assert!(started.try_recv().is_err());
        assert!(rx.try_recv().is_err());
        assert_eq!(budget.reserved_bytes(), bytes.len());
        if cancel_during_decode {
            cancel.cancel();
            assert!(
                task.await
                    .unwrap_err()
                    .to_string()
                    .contains("during decoding")
            );
            assert_eq!(offered.load(Ordering::Acquire), 0);
            assert!(!end.load(Ordering::Acquire));
        } else {
            ack.send(()).unwrap();
            assert_eq!(task.await.unwrap(), 4);
            let Some(playback_frame::Payload::Start(start)) = rx.recv().await.unwrap().payload
            else {
                panic!()
            };
            assert_eq!(start.source, proto::PlaybackSource::Native as i32);
            assert_eq!(
                start.output_binding,
                Some(alia_proto::output_control::encode_binding(original))
            );
            let Some(playback_frame::Payload::Audio(chunk)) = rx.recv().await.unwrap().payload
            else {
                panic!()
            };
            assert_eq!(chunk.pcm_s16le, &bytes[44..]);
            assert!(matches!(
                rx.recv().await.unwrap().payload,
                Some(playback_frame::Payload::End(_))
            ));
            assert_eq!(offered.load(Ordering::Acquire), 4);
            assert!(end.load(Ordering::Acquire));
        }
        assert!(rx.recv().await.is_none());
        assert_eq!(budget.reserved_bytes(), 0);
    }
}

#[tokio::test]
async fn fragmented_wav_preserves_original_scope_sequence_and_actual_rate() {
    let scope = VoiceScope {
        device_boot_id: uuid::Uuid::new_v4(),
        session_id: uuid::Uuid::new_v4(),
        generation_epoch: 7,
    };
    let source = wav(16000, &[1, 2, 3, 4], true);
    let payloads: Vec<_> = source
        .chunks(7)
        .map(|data| {
            Ok(AudioPayload {
                source: AudioSource::Tts,
                data: AudioBuffer::input(data.to_vec()),
                sample_rate: 24000,
                channels: 1,
                format: AudioFormat::Wav,
            })
        })
        .collect();
    let (tx, mut rx) = mpsc::channel(2);
    let (ack, ready) = oneshot::channel();
    let mut ack = Some(ack);
    let identity = identity(scope, 31);
    let producer = tokio::spawn(produce(
        Box::pin(futures::stream::iter(payloads)),
        tx,
        identity,
        binding(scope),
        Arc::new(AtomicU64::new(0)),
        Arc::new(TestObserver),
        ready,
        oneshot::channel().0,
        CancellationToken::new(),
        Arc::new(AtomicBool::new(false)),
    ));
    let mut samples = Vec::new();
    let mut next_sequence = 0;
    while let Some(frame) = rx.recv().await {
        assert_eq!(frame.scope, Some(encode_scope(scope)));
        assert_eq!(frame.playback_sequence, 31);
        assert_eq!(frame.playback_id, identity.playback_id.to_string());
        match frame.payload.unwrap() {
            playback_frame::Payload::Start(start) => {
                assert_eq!((start.sample_rate_hz, start.channels), (16000, 1));
                assert_eq!(start.source, proto::PlaybackSource::Tts as i32);
                assert_eq!(start.contract_version, PLAYBACK_CONTRACT_VERSION);
                ack.take().unwrap().send(()).unwrap();
            }
            playback_frame::Payload::Audio(audio) => {
                assert_eq!(audio.sequence, next_sequence);
                next_sequence += 1;
                assert_eq!(audio.sample_offset, samples.len() as u64);
                samples.extend(
                    audio
                        .pcm_s16le
                        .chunks_exact(2)
                        .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]])),
                );
            }
            playback_frame::Payload::End(end) => assert_eq!(end.total_samples, 4),
        }
    }
    assert_eq!(samples, [1, 2, 3, 4]);
    assert_eq!(producer.await.unwrap().unwrap(), 4);
}

#[test]
fn decoder_rejects_truncation_and_format_changes_without_speaking_headers() {
    let mut decoder = PcmDecoder::default();
    let bytes = wav(32000, &[1, 2], false);
    let mut pcm = Vec::new();
    for byte in bytes {
        pcm.extend(
            decoder
                .push(AudioPayload {
                    source: AudioSource::Tts,
                    data: AudioBuffer::input(vec![byte]),
                    sample_rate: 24000,
                    channels: 1,
                    format: AudioFormat::Wav,
                })
                .unwrap(),
        );
    }
    decoder.finish().unwrap();
    assert_eq!(pcm, vec![1, 0, 2, 0]);
    assert_eq!(decoder.spec, Some((32000, 1)));
    assert!(
        decoder
            .push(AudioPayload {
                source: AudioSource::Tts,
                data: AudioBuffer::input(vec![0, 0]),
                sample_rate: 32000,
                channels: 1,
                format: AudioFormat::Pcm16
            })
            .is_err()
    );
    let mut truncated = PcmDecoder::default();
    let mut bytes = wav(16000, &[1, 2], true);
    bytes.pop();
    truncated
        .push(AudioPayload {
            source: AudioSource::Tts,
            data: AudioBuffer::input(bytes),
            sample_rate: 16000,
            channels: 1,
            format: AudioFormat::Wav,
        })
        .unwrap();
    assert!(truncated.finish().is_err());
}

#[test]
fn fence_receipt_must_prove_matching_session_and_minimum_epoch() {
    let scope = VoiceScope {
        device_boot_id: uuid::Uuid::new_v4(),
        session_id: uuid::Uuid::new_v4(),
        generation_epoch: 3,
    };
    let mut receipt = proto::FenceReceipt {
        final_progress: None,
        playback_id: None,
        playback_sequence: None,
        applied: false,
        active_scope: None,
        session_closed: true,
    };
    assert!(validate_fence_receipt(scope, false, &receipt).is_err());
    assert!(validate_fence_receipt(scope, true, &receipt).is_ok());
    receipt.session_closed = false;
    receipt.active_scope = Some(encode_scope(VoiceScope {
        generation_epoch: 2,
        ..scope
    }));
    assert!(validate_fence_receipt(scope, false, &receipt).is_err());
    receipt.active_scope = Some(encode_scope(scope));
    assert!(
        validate_fence_receipt(scope, false, &receipt).is_ok(),
        "idempotent applied=false can satisfy the floor"
    );
    assert!(validate_fence_receipt(scope, true, &receipt).is_err());
    receipt.active_scope.as_mut().unwrap().session_id = uuid::Uuid::new_v4().to_string();
    assert!(validate_fence_receipt(scope, false, &receipt).is_err());
    assert!(
        validate_fence_receipt(scope, true, &receipt).is_ok(),
        "late old close leaves a replacement session alone"
    );
}

#[tokio::test]
async fn idle_receipt_timeout_cancels_and_joins_the_audio_producer() {
    use std::pin::Pin;
    use std::sync::atomic::AtomicBool;
    use tonic::{Request, Response, Status};

    struct SilentDevice;
    #[tonic::async_trait]
    impl proto::playback_server::Playback for SilentDevice {
        async fn retire_output(
            &self,
            _: tonic::Request<proto::RetireOutputRequest>,
        ) -> Result<tonic::Response<proto::RetireOutputReceipt>, tonic::Status> {
            Err(tonic::Status::unimplemented(
                "transport-only fixture has no original output owner",
            ))
        }
        async fn register_output(
            &self,
            _: tonic::Request<proto::RegisterOutputRequest>,
        ) -> Result<tonic::Response<proto::RegisterOutputReceipt>, tonic::Status> {
            Err(tonic::Status::unimplemented(
                "transport-only fixture does not admit outputs",
            ))
        }
        async fn control(
            &self,
            _: tonic::Request<proto::ControlRequest>,
        ) -> Result<tonic::Response<proto::ControlResponse>, tonic::Status> {
            Err(tonic::Status::unimplemented(
                "transport-only fixture does not control outputs",
            ))
        }
        async fn observe_control(
            &self,
            _: tonic::Request<proto::ControlRequest>,
        ) -> Result<tonic::Response<proto::ControlResponse>, tonic::Status> {
            Err(tonic::Status::unimplemented(
                "transport-only fixture has no control facts",
            ))
        }

        type PushStream =
            Pin<Box<dyn futures::Stream<Item = Result<proto::PlaybackReceipt, Status>> + Send>>;
        async fn push(
            &self,
            request: Request<tonic::Streaming<proto::PlaybackFrame>>,
        ) -> Result<Response<Self::PushStream>, Status> {
            let pending = async_stream::stream! {
                let _incoming = request.into_inner();
                std::future::pending::<()>().await;
                yield Ok(proto::PlaybackReceipt::default());
            };
            Ok(Response::new(Box::pin(pending)))
        }
        async fn fence(
            &self,
            _: Request<proto::FenceRequest>,
        ) -> Result<Response<proto::FenceReceipt>, Status> {
            Err(Status::unimplemented("unused"))
        }
    }
    struct SourceDropped(Arc<AtomicBool>);
    impl Drop for SourceDropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = tokio_util::sync::CancellationToken::new();
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        let incoming = async_stream::stream! { loop { yield listener.accept().await.map(|(stream, _)| stream); } };
        tonic::transport::Server::builder()
            .add_service(proto::playback_server::PlaybackServer::new(SilentDevice))
            .serve_with_incoming_shutdown(incoming, stop.cancelled())
            .await
            .unwrap();
    });
    let client = PlaybackClient::connect(endpoint).await.unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let watched = dropped.clone();
    let audio = async_stream::stream! {
        let _dropped = SourceDropped(watched);
        yield Ok(AudioPayload { source: AudioSource::Tts, data: AudioBuffer::input(vec![1, 0]), sample_rate: 16000, channels: 1, format: AudioFormat::Pcm16 });
        std::future::pending::<()>().await;
    };
    let scope = VoiceScope {
        device_boot_id: uuid::Uuid::new_v4(),
        session_id: uuid::Uuid::new_v4(),
        generation_epoch: 1,
    };
    let report = push(
        client,
        identity(scope, 1),
        binding(scope),
        Box::pin(audio),
        tonic::metadata::MetadataMap::new(),
        Arc::new(TestObserver),
        CancellationToken::new(),
        Duration::from_millis(50),
    )
    .await
    .unwrap();
    assert!(
        matches!(report.observation_end, ObservationEnd::Unknown { reason } if reason.contains("timeout"))
    );
    assert!(
        dropped.load(Ordering::Acquire),
        "producer must be joined after cancellation"
    );
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[derive(Default)]
struct EvidenceObserver {
    format: std::sync::Mutex<Option<(u32, u16)>>,
    offered: AtomicU64,
    progress: std::sync::Mutex<Vec<PlaybackProgress>>,
    changed: tokio::sync::Notify,
    start_gate: Option<Arc<tokio::sync::Semaphore>>,
    offer_gate: Option<Arc<tokio::sync::Semaphore>>,
    terminal_gate: Option<Arc<tokio::sync::Semaphore>>,
}
#[async_trait::async_trait]
impl PlaybackObserver for EvidenceObserver {
    async fn start(&self, rate: u32, channels: u16) -> Result<()> {
        *self.format.lock().unwrap() = Some((rate, channels));
        self.changed.notify_one();
        if let Some(gate) = &self.start_gate {
            gate.acquire().await?.forget();
        }
        Ok(())
    }
    async fn offered(&self, frames: u64) -> Result<()> {
        self.changed.notify_one();
        if let Some(gate) = &self.offer_gate {
            gate.acquire().await?.forget();
        }
        self.offered.store(frames, Ordering::Release);
        Ok(())
    }
    async fn progress(&self, progress: PlaybackProgress) -> Result<()> {
        let terminal = progress.observation_end.is_some();
        self.progress.lock().unwrap().push(progress);
        self.changed.notify_one();
        if terminal && let Some(gate) = &self.terminal_gate {
            gate.acquire().await?.forget();
        }
        Ok(())
    }
}
impl EvidenceObserver {
    async fn wait(&self, condition: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let changed = self.changed.notified();
                if condition() {
                    return;
                }
                changed.await;
            }
        })
        .await
        .unwrap();
    }
}

#[derive(Clone, Copy)]
enum FenceProof {
    Latest,
    Missing,
    Submitted(u64),
    OpenStream,
    TerminalThenMissing(proto::ObservationEnd),
}
struct StreamFence {
    push_open: AtomicBool,
    input_closed: AtomicBool,
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    probe: tokio::sync::Semaphore,
}
impl Default for StreamFence {
    fn default() -> Self {
        Self {
            push_open: AtomicBool::new(false),
            input_closed: AtomicBool::new(false),
            entered: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
            probe: tokio::sync::Semaphore::new(0),
        }
    }
}
struct PushOpen(Arc<StreamFence>);
impl Drop for PushOpen {
    fn drop(&mut self) {
        self.0.push_open.store(false, Ordering::Release);
    }
}
struct EvidenceDevice {
    proof: FenceProof,
    observer: Arc<EvidenceObserver>,
    wire: Arc<std::sync::Mutex<Vec<proto::PlaybackFrame>>>,
    commands: std::sync::Mutex<Option<mpsc::UnboundedReceiver<Option<u64>>>>,
    fences: Arc<std::sync::Mutex<Vec<proto::FenceRequest>>>,
    stream_fence: Arc<StreamFence>,
}
#[tonic::async_trait]
impl proto::playback_server::Playback for EvidenceDevice {
    async fn retire_output(
        &self,
        _: tonic::Request<proto::RetireOutputRequest>,
    ) -> Result<tonic::Response<proto::RetireOutputReceipt>, tonic::Status> {
        Err(tonic::Status::unimplemented(
            "transport-only fixture has no original output owner",
        ))
    }
    async fn register_output(
        &self,
        _: tonic::Request<proto::RegisterOutputRequest>,
    ) -> Result<tonic::Response<proto::RegisterOutputReceipt>, tonic::Status> {
        Err(tonic::Status::unimplemented(
            "transport-only fixture does not admit outputs",
        ))
    }
    async fn control(
        &self,
        _: tonic::Request<proto::ControlRequest>,
    ) -> Result<tonic::Response<proto::ControlResponse>, tonic::Status> {
        Err(tonic::Status::unimplemented(
            "transport-only fixture does not control outputs",
        ))
    }
    async fn observe_control(
        &self,
        _: tonic::Request<proto::ControlRequest>,
    ) -> Result<tonic::Response<proto::ControlResponse>, tonic::Status> {
        Err(tonic::Status::unimplemented(
            "transport-only fixture has no control facts",
        ))
    }

    type PushStream = std::pin::Pin<
        Box<dyn futures::Stream<Item = Result<proto::PlaybackReceipt, tonic::Status>> + Send>,
    >;
    async fn push(
        &self,
        request: tonic::Request<tonic::Streaming<proto::PlaybackFrame>>,
    ) -> Result<tonic::Response<Self::PushStream>, tonic::Status> {
        let mut commands = self.commands.lock().unwrap().take().unwrap();
        let mut incoming = request.into_inner();
        let wire = self.wire.clone();
        let observer = self.observer.clone();
        let stream_fence = self.stream_fence.clone();
        let proof = self.proof;
        let streaming = matches!(
            proof,
            FenceProof::OpenStream | FenceProof::TerminalThenMissing(_)
        );
        let stream = async_stream::stream! {
            stream_fence.push_open.store(true, Ordering::Release);
            let _open = PushOpen(stream_fence.clone());
            let first = incoming.message().await.unwrap().unwrap();
            assert_eq!(*observer.format.lock().unwrap(), Some((16000, 1)));
            let Some(playback_frame::Payload::Start(start)) = &first.payload else { panic!("expected Start"); };
            let original = alia_proto::output_control::decode_binding(start.output_binding.as_ref().unwrap()).unwrap();
            assert_eq!(Some(encode_scope(original.scope)), first.scope);
            wire.lock().unwrap().push(first.clone());
            let mut receipt = proto::PlaybackReceipt {
                scope: first.scope.clone(), playback_id: first.playback_id.clone(), playback_sequence: first.playback_sequence,
                state: proto::PlaybackState::Accepted as i32, contract_version: PLAYBACK_CONTRACT_VERSION,
                // An independent Control observation may consume sequence 1
                // before the first Push ACK. Only monotonicity is guaranteed.
                receipt_sequence: 2, submitted_samples: Some(0),
                backend: Some(proto::SubmissionBackend { instance_id: uuid::Uuid::new_v4().to_string(),
                    boundary: proto::SubmissionBoundary::AlsaWriteAccepted as i32, output_sample_rate_hz: 48000, output_channels: 2 }),
                ..Default::default()
            };
            yield Ok(receipt.clone());
            yield Ok(receipt.clone()); // An exact ACK replay must not advance the ledger twice.
            let mut ended = false;
            loop {
                let frame = tokio::select! { biased;
                    frame = incoming.message() => match frame {
                        Ok(Some(frame)) => frame,
                        _ => { stream_fence.input_closed.store(true, Ordering::Release); break; },
                    },
                    Some(_) = commands.recv(), if streaming => {
                        if let FenceProof::TerminalThenMissing(end) = proof {
                            receipt.receipt_sequence += 1;
                            receipt.observation_end = end as i32;
                            receipt.state = if end == proto::ObservationEnd::Failed {
                                proto::PlaybackState::Failed as i32
                            } else {
                                proto::PlaybackState::Unknown as i32
                            };
                            receipt.reason = "native backend stopped".into();
                            yield Ok(receipt.clone());
                            std::future::pending::<()>().await;
                        }
                        stream_fence.probe.add_permits(1);
                        continue;
                    },
                };
                wire.lock().unwrap().push(frame.clone());
                match frame.payload.unwrap() {
                    playback_frame::Payload::Audio(audio) => {
                        receipt.accepted_samples += audio.pcm_s16le.len() as u64 / 2;
                        assert!(observer.offered.load(Ordering::Acquire) >= receipt.accepted_samples,
                            "Audio must follow durable offered admission");
                    },
                    playback_frame::Payload::End(end) => { assert_eq!(end.total_samples, receipt.accepted_samples); ended = true; },
                    _ => panic!("duplicate Start"),
                }
                if !ended {
                    receipt.receipt_sequence += 1;
                    yield Ok(receipt.clone());
                }
            }
            if streaming && !ended { return; }
            assert!(ended);
            receipt.end_accepted = true;
            receipt.receipt_sequence += 1;
            yield Ok(receipt.clone());
            while let Some(submitted) = commands.recv().await {
                receipt.receipt_sequence += 1;
                if let Some(submitted) = submitted { receipt.submitted_samples = Some(submitted); }
                if receipt.submitted_samples == Some(receipt.accepted_samples) {
                    receipt.observation_end = proto::ObservationEnd::SubmissionFinished as i32;
                    receipt.state = proto::PlaybackState::Submitted as i32;
                }
                yield Ok(receipt.clone());
                if receipt.observation_end != 0 { break; }
            }
        };
        Ok(tonic::Response::new(Box::pin(stream)))
    }
    async fn fence(
        &self,
        request: tonic::Request<proto::FenceRequest>,
    ) -> Result<tonic::Response<proto::FenceReceipt>, tonic::Status> {
        let request = request.into_inner();
        self.fences.lock().unwrap().push(request.clone());
        if matches!(self.proof, FenceProof::OpenStream) {
            self.stream_fence.entered.add_permits(1);
            self.stream_fence.release.acquire().await.unwrap().forget();
        }
        let mut final_progress =
            self.observer
                .progress
                .lock()
                .unwrap()
                .last()
                .map(|last| proto::PlaybackReceipt {
                    scope: Some(encode_scope(last.identity.scope)),
                    playback_id: last.identity.playback_id.to_string(),
                    playback_sequence: last.identity.playback_sequence,
                    receipt_sequence: last.receipt_sequence + 1,
                    contract_version: PLAYBACK_CONTRACT_VERSION,
                    accepted_samples: last.accepted_source_frames,
                    submitted_samples: last.submitted_source_frames,
                    end_accepted: last.end_accepted,
                    observation_end: proto::ObservationEnd::Cancelled as i32,
                    state: proto::PlaybackState::Cancelled as i32,
                    reason: request.reason.clone(),
                    backend: last.backend.as_ref().map(|b| proto::SubmissionBackend {
                        instance_id: b.instance_id.to_string(),
                        boundary: proto::SubmissionBoundary::AlsaWriteAccepted as i32,
                        output_sample_rate_hz: b.output_sample_rate_hz,
                        output_channels: b.output_channels,
                    }),
                    ..Default::default()
                });
        match self.proof {
            FenceProof::Latest => {}
            FenceProof::Missing | FenceProof::TerminalThenMissing(_) => final_progress = None,
            FenceProof::Submitted(frames) => {
                final_progress.as_mut().unwrap().submitted_samples = Some(frames)
            }
            FenceProof::OpenStream => {
                if !self.stream_fence.push_open.load(Ordering::Acquire)
                    || self.stream_fence.input_closed.load(Ordering::Acquire)
                {
                    let progress = final_progress.as_mut().unwrap();
                    progress.observation_end = proto::ObservationEnd::Unknown as i32;
                    progress.state = proto::PlaybackState::Unknown as i32;
                    progress.reason =
                        "Push disconnected before its exact cancellation fence".into();
                }
            }
        }
        Ok(tonic::Response::new(proto::FenceReceipt {
            applied: true,
            final_progress,
            active_scope: request.scope,
            session_closed: false,
            playback_id: request.playback_id,
            playback_sequence: request.playback_sequence,
        }))
    }
}
struct EvidenceFixture {
    client: PlaybackClient<Channel>,
    commands: mpsc::UnboundedSender<Option<u64>>,
    wire: Arc<std::sync::Mutex<Vec<proto::PlaybackFrame>>>,
    fences: Arc<std::sync::Mutex<Vec<proto::FenceRequest>>>,
    stream_fence: Arc<StreamFence>,
    shutdown: CancellationToken,
    server: tokio::task::JoinHandle<()>,
}
impl EvidenceFixture {
    async fn new(observer: Arc<EvidenceObserver>) -> Self {
        Self::with_proof(observer, FenceProof::Latest).await
    }
    async fn with_proof(observer: Arc<EvidenceObserver>, proof: FenceProof) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let wire = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fences = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stream_fence = Arc::new(StreamFence::default());
        let device = EvidenceDevice {
            proof,
            observer,
            wire: wire.clone(),
            commands: std::sync::Mutex::new(Some(receiver)),
            fences: fences.clone(),
            stream_fence: stream_fence.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            let incoming = async_stream::stream! { loop { yield listener.accept().await.map(|(stream, _)| stream); } };
            tonic::transport::Server::builder()
                .add_service(proto::playback_server::PlaybackServer::new(device))
                .serve_with_incoming_shutdown(incoming, stop.cancelled())
                .await
                .unwrap();
        });
        let client = PlaybackClient::connect(endpoint).await.unwrap();
        Self {
            client,
            commands,
            wire,
            fences,
            stream_fence,
            shutdown,
            server,
        }
    }
    async fn finish(self) {
        drop(self.client);
        drop(self.commands);
        self.shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(3), self.server)
            .await
            .unwrap()
            .unwrap();
    }
}
fn delivery_identity() -> PlaybackIdentity {
    identity(
        VoiceScope {
            device_boot_id: uuid::Uuid::new_v4(),
            session_id: uuid::Uuid::new_v4(),
            generation_epoch: 1,
        },
        5,
    )
}
fn stereo_audio() -> AudioPayloadStream {
    Box::pin(futures::stream::iter([Ok(AudioPayload {
        source: AudioSource::Tts,
        data: AudioBuffer::input(
            [1000_i16, 3000, -1000, 1000, 4000, 2000, -2000, -4000]
                .into_iter()
                .flat_map(i16::to_le_bytes)
                .collect(),
        ),
        sample_rate: 16000,
        channels: 2,
        format: AudioFormat::Pcm16,
    })]))
}

#[tokio::test]
async fn durable_gates_precede_wire_and_end_continues_monotonic_submission_evidence() {
    let start_gate = Arc::new(tokio::sync::Semaphore::new(0));
    let offer_gate = Arc::new(tokio::sync::Semaphore::new(0));
    let observer = Arc::new(EvidenceObserver {
        start_gate: Some(start_gate.clone()),
        offer_gate: Some(offer_gate.clone()),
        ..Default::default()
    });
    let f = EvidenceFixture::new(observer.clone()).await;
    let id = delivery_identity();
    let mut delivery = tokio::spawn(push(
        f.client.clone(),
        id,
        binding(id.scope),
        stereo_audio(),
        Default::default(),
        observer.clone(),
        CancellationToken::new(),
        Duration::from_secs(5),
    ));
    observer
        .wait(|| observer.format.lock().unwrap().is_some())
        .await;
    assert!(
        f.wire.lock().unwrap().is_empty(),
        "Start awaits durable format admission"
    );
    start_gate.add_permits(1);
    tokio::select! {
        result = &mut delivery => panic!("delivery ended before Audio admission: {result:?}"),
        _ = observer.wait(|| !observer.progress.lock().unwrap().is_empty()) => {}
    }
    assert_eq!(
        f.wire.lock().unwrap().len(),
        1,
        "Audio awaits durable offered admission"
    );
    offer_gate.add_permits(1);
    observer
        .wait(|| {
            observer
                .progress
                .lock()
                .unwrap()
                .last()
                .is_some_and(|p| p.end_accepted)
        })
        .await;
    assert!(
        !delivery.is_finished(),
        "EndAccepted is not a submission observation end"
    );
    f.commands.send(Some(2)).unwrap();
    observer
        .wait(|| {
            observer
                .progress
                .lock()
                .unwrap()
                .last()
                .is_some_and(|p| p.submitted_source_frames == Some(2))
        })
        .await;
    f.commands.send(Some(4)).unwrap();
    let report = delivery.await.unwrap().unwrap();
    assert_eq!(report.observation_end, ObservationEnd::SubmissionFinished);
    let progress = report.progress.unwrap();
    assert_eq!(progress.identity, id);
    assert_eq!(
        progress.accepted_source_frames, 4,
        "stereo counts frames, not scalar samples"
    );
    assert_eq!(progress.submitted_source_frames, Some(4));
    assert_eq!(progress.presented_source_frames, None);
    let observed = observer.progress.lock().unwrap().clone();
    assert_eq!(observed[0].receipt_sequence, 2);
    for pair in observed.windows(2) {
        pair[1].validate(Some(&pair[0]), 4).unwrap();
    }
    let bytes: Vec<u8> = f
        .wire
        .lock()
        .unwrap()
        .iter()
        .flat_map(|f| match &f.payload {
            Some(playback_frame::Payload::Audio(audio)) => audio.pcm_s16le.clone(),
            _ => Vec::new(),
        })
        .collect();
    let pcm: Vec<_> = bytes
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();
    assert_eq!(pcm, [2000, 0, 3000, -3000]);
    assert!(f.fences.lock().unwrap().is_empty());
    f.finish().await;
}

#[tokio::test]
async fn heartbeats_do_not_extend_delivery_deadline_and_exact_cancel_keeps_prefix() {
    let observer = Arc::new(EvidenceObserver::default());
    let f = EvidenceFixture::new(observer.clone()).await;
    let id = delivery_identity();
    let delivery = tokio::spawn(push(
        f.client.clone(),
        id,
        binding(id.scope),
        stereo_audio(),
        Default::default(),
        observer.clone(),
        CancellationToken::new(),
        Duration::from_secs(5),
    ));
    observer
        .wait(|| {
            observer
                .progress
                .lock()
                .unwrap()
                .last()
                .is_some_and(|p| p.end_accepted)
        })
        .await;
    f.commands.send(Some(2)).unwrap();
    observer
        .wait(|| {
            observer
                .progress
                .lock()
                .unwrap()
                .last()
                .is_some_and(|p| p.submitted_source_frames == Some(2))
        })
        .await;
    // Keep the receipt-idle deadline alive while advancing virtual wall time.
    for _ in 0..119 {
        let before = observer.progress.lock().unwrap().len();
        f.commands.send(None).unwrap();
        observer
            .wait(|| observer.progress.lock().unwrap().len() > before)
            .await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::time::resume();
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    let report = tokio::time::timeout(Duration::from_secs(3), delivery)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        matches!(report.observation_end, ObservationEnd::Cancelled { reason } if reason.contains("absolute"))
    );
    assert_eq!(report.progress.unwrap().submitted_source_frames, Some(2));
    let fences = f.fences.lock().unwrap().clone();
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].playback_id, Some(id.playback_id.to_string()));
    assert_eq!(fences[0].playback_sequence, Some(id.playback_sequence));
    assert!(!fences[0].close_session);
    f.finish().await;
}

#[test]
fn decoder_rejects_unimplemented_presentation_and_wrong_identity_or_contract() {
    let id = delivery_identity();
    let valid = proto::PlaybackReceipt {
        scope: Some(encode_scope(id.scope)),
        playback_id: id.playback_id.to_string(),
        playback_sequence: id.playback_sequence,
        contract_version: PLAYBACK_CONTRACT_VERSION,
        receipt_sequence: 1,
        state: proto::PlaybackState::Accepted as i32,
        ..Default::default()
    };
    assert!(decode_receipt(id, valid.clone()).is_ok());
    let mut wrong = valid.clone();
    wrong.presented_samples = Some(0);
    assert!(decode_receipt(id, wrong).is_err());
    let mut wrong = valid.clone();
    wrong.playback_id = uuid::Uuid::new_v4().to_string();
    assert!(decode_receipt(id, wrong).is_err());
    let mut wrong = valid.clone();
    wrong.contract_version = 2;
    assert!(decode_receipt(id, wrong).is_err());
    let mut wrong = valid;
    wrong.observation_end = proto::ObservationEnd::PresentedFinished as i32;
    assert!(decode_receipt(id, wrong).is_err());
}

#[tokio::test]
async fn precise_cancel_merges_final_prefix_and_bare_control_ack_is_unknown() {
    for proof in [FenceProof::Submitted(3), FenceProof::Missing] {
        let observer = Arc::new(EvidenceObserver::default());
        let f = EvidenceFixture::with_proof(observer.clone(), proof).await;
        let id = delivery_identity();
        let cancel = CancellationToken::new();
        let delivery = tokio::spawn(push(
            f.client.clone(),
            id,
            binding(id.scope),
            stereo_audio(),
            Default::default(),
            observer.clone(),
            cancel.clone(),
            Duration::from_secs(5),
        ));
        observer
            .wait(|| {
                observer
                    .progress
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|p| p.end_accepted)
            })
            .await;
        f.commands.send(Some(2)).unwrap();
        observer
            .wait(|| {
                observer
                    .progress
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|p| p.submitted_source_frames == Some(2))
            })
            .await;
        let before_cancel = observer.progress.lock().unwrap().clone();
        cancel.cancel();
        let report = delivery.await.unwrap().unwrap();
        match proof {
            FenceProof::Submitted(_) => {
                assert!(matches!(
                    report.observation_end,
                    ObservationEnd::Cancelled { .. }
                ));
                assert_eq!(
                    report.progress.unwrap().submitted_source_frames,
                    Some(3),
                    "entered write settled after the last Push receipt"
                );
            }
            FenceProof::Missing => {
                assert_eq!(
                    *observer.progress.lock().unwrap(),
                    before_cancel,
                    "local Unknown must not invent a device receipt or occupy its sequence"
                );
                assert_eq!(report.progress.as_ref(), before_cancel.last());
                assert!(matches!(
                    report.observation_end,
                    ObservationEnd::Unknown { .. }
                ));
                assert_eq!(report.progress.unwrap().submitted_source_frames, Some(2));
            }
            _ => unreachable!(),
        }
        f.finish().await;
    }
}

enum StreamingCancellation {
    Token,
    ProducerError,
    ReceiptTimeout,
}

async fn streaming_cancellation_keeps_push_until_fenced(cause: StreamingCancellation) {
    let observer = Arc::new(EvidenceObserver::default());
    let f = EvidenceFixture::with_proof(observer.clone(), FenceProof::OpenStream).await;
    let id = delivery_identity();
    let cancel = CancellationToken::new();
    let (source, receiver) = mpsc::channel(2);
    let audio = stereo_audio().chain(tokio_stream::wrappers::ReceiverStream::new(receiver));
    let delivery = tokio::spawn(push(
        f.client.clone(),
        id,
        binding(id.scope),
        Box::pin(audio),
        Default::default(),
        observer.clone(),
        cancel.clone(),
        if matches!(cause, StreamingCancellation::ReceiptTimeout) {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(5)
        },
    ));
    observer
        .wait(|| {
            observer
                .progress
                .lock()
                .unwrap()
                .last()
                .is_some_and(|progress| progress.accepted_source_frames == 4)
        })
        .await;
    match cause {
        StreamingCancellation::ProducerError => {
            source
                .send(Err(anyhow::anyhow!("original output retired")))
                .await
                .unwrap();
        }
        StreamingCancellation::Token => cancel.cancel(),
        StreamingCancellation::ReceiptTimeout => {}
    }
    tokio::time::timeout(Duration::from_secs(3), f.stream_fence.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    // A device-side probe must still be handled while its exact fence is held.
    // Input EOF is selected before the probe, so retaining only receipts fails.
    let offered = observer.offered.load(Ordering::Acquire);
    let frames = f.wire.lock().unwrap().len();
    let _ = source
        .send(Ok(AudioPayload {
            source: AudioSource::Tts,
            data: AudioBuffer::input(vec![9, 0, 11, 0]),
            sample_rate: 16000,
            channels: 2,
            format: AudioFormat::Pcm16,
        }))
        .await;
    let sent = f.commands.send(None).is_ok();
    let probe_received = {
        let probe =
            tokio::time::timeout(Duration::from_millis(500), f.stream_fence.probe.acquire()).await;
        match probe {
            Ok(Ok(permit)) => {
                permit.forget();
                true
            }
            _ => false,
        }
    };
    let push_open = f.stream_fence.push_open.load(Ordering::Acquire);
    let input_closed = f.stream_fence.input_closed.load(Ordering::Acquire);
    let no_new_audio = observer.offered.load(Ordering::Acquire) == offered
        && f.wire.lock().unwrap().len() == frames;
    f.stream_fence.release.add_permits(1);
    let report = tokio::time::timeout(Duration::from_secs(3), delivery).await;
    drop(source);
    f.finish().await;
    assert!(
        sent && probe_received && push_open && !input_closed,
        "exact fence lost its open Push: probe_sent={sent}, probe_received={probe_received}, push_open={push_open}, input_closed={input_closed}"
    );
    assert!(
        no_new_audio,
        "cancellation admitted more PCM while the fence was pending"
    );
    let report = report.unwrap().unwrap().unwrap();
    assert!(matches!(
        report.observation_end,
        ObservationEnd::Cancelled { .. }
    ));
    let progress = report.progress.unwrap();
    assert_eq!(progress.identity, id);
    assert_eq!(progress.accepted_source_frames, 4);
    assert!(
        !progress.end_accepted,
        "streaming cancellation must not fabricate End"
    );
    assert_eq!(progress.submitted_source_frames, Some(0));
    assert_eq!(progress.presented_source_frames, None);
}

#[tokio::test]
async fn streaming_token_cancel_keeps_upload_and_receipts_until_exact_fence() {
    streaming_cancellation_keeps_push_until_fenced(StreamingCancellation::Token).await;
}

#[tokio::test]
async fn streaming_producer_error_keeps_upload_and_receipts_until_exact_fence() {
    streaming_cancellation_keeps_push_until_fenced(StreamingCancellation::ProducerError).await;
}

#[tokio::test]
async fn streaming_receipt_timeout_keeps_upload_and_receipts_until_exact_fence() {
    streaming_cancellation_keeps_push_until_fenced(StreamingCancellation::ReceiptTimeout).await;
}

#[tokio::test]
async fn terminal_receipt_survives_cancelled_observer_ack_and_failed_fence() {
    for end in [
        proto::ObservationEnd::Failed,
        proto::ObservationEnd::Unknown,
    ] {
        let observer = Arc::new(EvidenceObserver {
            terminal_gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
            ..Default::default()
        });
        let f = EvidenceFixture::with_proof(observer.clone(), FenceProof::TerminalThenMissing(end))
            .await;
        let id = delivery_identity();
        let (source, receiver) = mpsc::channel(1);
        let audio = stereo_audio().chain(tokio_stream::wrappers::ReceiverStream::new(receiver));
        let delivery = tokio::spawn(push(
            f.client.clone(),
            id,
            binding(id.scope),
            Box::pin(audio),
            Default::default(),
            observer.clone(),
            CancellationToken::new(),
            Duration::from_secs(5),
        ));
        observer
            .wait(|| {
                observer
                    .progress
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|progress| progress.accepted_source_frames == 4)
            })
            .await;
        f.commands.send(None).unwrap();
        observer
            .wait(|| {
                observer
                    .progress
                    .lock()
                    .unwrap()
                    .last()
                    .is_some_and(|progress| progress.observation_end.is_some())
            })
            .await;
        let committed = observer.progress.lock().unwrap().last().unwrap().clone();
        // The terminal receipt committed, but its observer acknowledgement has not returned.
        source
            .send(Err(anyhow::anyhow!("dispatch permit is no longer active")))
            .await
            .unwrap();
        let report = tokio::time::timeout(Duration::from_secs(3), delivery).await;
        drop(source);
        let fences = f.fences.lock().unwrap().len();
        f.finish().await;
        let report = report.unwrap().unwrap().unwrap();
        assert_eq!(fences, 1);
        assert_eq!(
            report.progress,
            Some(committed.clone()),
            "lost a verified terminal receipt during observer acknowledgement"
        );
        assert_eq!(
            Some(report.observation_end),
            committed.observation_end,
            "a failed Fence must not replace known terminal evidence with a transport error"
        );
    }
}
