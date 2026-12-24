use std::sync::{Arc, Mutex};
use std::time::Duration;

use alia_embedded::binding::BindingManager;
use alia_embedded::grpc::AudioStreamService;
use alia_embedded::module::audio_debug::AudioDebugRecorder;
use alia_embedded::module::context::{EventBus, ModuleEvent};
use alia_embedded::module::lifecycle::ModuleLifecycle;
use alia_embedded::module::noop::NoopDirectResponse;
use alia_embedded::module::traits::AudioPlaybackBackend;
use alia_embedded::storage::EmbeddedStore;
use alia_proto::audio::audio_stream_client::AudioStreamClient;
use alia_proto::audio::audio_stream_server::AudioStreamServer;
use alia_proto::audio::{
    AudioChunk, AudioEncoding, PLAYBACK_REQUEST_ID_HEADER, PlayAudioRequest, StopPlaybackRequest,
};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::{Channel, Server};
use tonic::{Code, Request, Status};

const RPC_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct RecordingPlayback {
    chunks: Mutex<Vec<(Vec<i16>, u32)>>,
    changed: Notify,
}

#[tonic::async_trait]
impl ModuleLifecycle for RecordingPlayback {
    fn name(&self) -> &'static str {
        "recording_playback"
    }
}

impl AudioPlaybackBackend for RecordingPlayback {
    fn play(&self, pcm: &[i16], sample_rate: u32) -> anyhow::Result<()> {
        self.chunks
            .lock()
            .unwrap()
            .push((pcm.to_vec(), sample_rate));
        self.changed.notify_one();
        Ok(())
    }

    fn stop_playback(&self) -> anyhow::Result<()> {
        Ok(())
    }

    fn is_available(&self) -> bool {
        true
    }
}

impl RecordingPlayback {
    async fn wait_for_chunks(&self, count: usize) {
        timeout(RPC_DEADLINE, async {
            loop {
                let notified = self.changed.notified();
                if self.chunks.lock().unwrap().len() >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("mock backend should receive audio promptly");
    }

    fn chunks(&self) -> Vec<(Vec<i16>, u32)> {
        self.chunks.lock().unwrap().clone()
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    playback: Arc<RecordingPlayback>,
    client: AudioStreamClient<Channel>,
    event_bus: EventBus,
    server: JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = EmbeddedStore::open(dir.path().join("state.sqlite3"))
            .await
            .unwrap();
        let binding = Arc::new(BindingManager::new(store, 3, 60));
        binding
            .seed_dev_binding("dev", "Dev", "http://127.0.0.1:3000")
            .await
            .unwrap();
        let playback = Arc::new(RecordingPlayback::default());
        let event_bus = EventBus::new(32);
        let service = AudioStreamService::new(
            playback.clone(),
            Arc::new(NoopDirectResponse),
            binding,
            event_bus.clone(),
            AudioDebugRecorder::new(Default::default()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let incoming = async_stream::stream! {
            loop {
                yield listener.accept().await.map(|(socket, _)| socket);
            }
        };
        let server = tokio::spawn(async move {
            Server::builder()
                .add_service(AudioStreamServer::new(service))
                .serve_with_incoming(incoming)
                .await
                .unwrap();
        });
        let client = AudioStreamClient::connect(endpoint).await.unwrap();
        Self {
            _dir: dir,
            playback,
            client,
            event_bus,
            server,
        }
    }

    async fn prime(&self, id: &str, interrupt: bool, sample_rate: u32) -> Result<(), Status> {
        let mut response = self
            .client
            .clone()
            .play_audio(auth(PlayAudioRequest {
                request_id: id.to_string(),
                source: "tts".to_string(),
                encoding: AudioEncoding::PcmS16le as i32,
                sample_rate,
                interrupt_current: interrupt,
            }))
            .await?
            .into_inner();
        assert!(response.message().await?.is_some());
        Ok(())
    }

    async fn upload(&self, id: Option<&str>, chunks: Vec<AudioChunk>) -> Result<bool, Status> {
        let mut request = auth(tokio_stream::iter(chunks));
        if let Some(id) = id {
            request
                .metadata_mut()
                .insert(PLAYBACK_REQUEST_ID_HEADER, id.parse().unwrap());
        }
        Ok(self
            .client
            .clone()
            .upload_audio(request)
            .await?
            .into_inner()
            .accepted)
    }

    fn open_upload(
        &self,
        id: &str,
    ) -> (mpsc::Sender<AudioChunk>, JoinHandle<Result<bool, Status>>) {
        let (tx, rx) = mpsc::channel(4);
        let mut request = auth(ReceiverStream::new(rx));
        request
            .metadata_mut()
            .insert(PLAYBACK_REQUEST_ID_HEADER, id.parse().unwrap());
        let mut client = self.client.clone();
        let task =
            tokio::spawn(
                async move { Ok(client.upload_audio(request).await?.into_inner().accepted) },
            );
        (tx, task)
    }

    async fn stop(&self) {
        let response = timeout(
            RPC_DEADLINE,
            self.client.clone().stop_playback(auth(StopPlaybackRequest {
                request_id: "stop-command".to_string(),
                reason: "user_interrupt".to_string(),
            })),
        )
        .await
        .expect("StopPlayback must not wait for the upload to finish")
        .unwrap();
        assert!(response.into_inner().accepted);
    }
}

fn auth<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request
        .metadata_mut()
        .insert("authorization", "Bearer dev-token".parse().unwrap());
    request
}

fn chunk(samples: &[i16]) -> AudioChunk {
    AudioChunk {
        opus_data: samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect(),
        sequence: 0,
        timestamp_us: 0,
        encoding: AudioEncoding::PcmS16le as i32,
    }
}

async fn cancelled(task: JoinHandle<Result<bool, Status>>) {
    let error = timeout(RPC_DEADLINE, task)
        .await
        .expect("cancelled uploads must not wait for another chunk or the playback drain")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), Code::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_requires_matching_identity_without_consuming_the_primed_session() {
    let harness = Harness::new().await;
    harness.prime("A", false, 24_000).await.unwrap();
    assert_eq!(
        harness
            .upload(None, vec![chunk(&[1])])
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        harness
            .upload(Some(""), vec![chunk(&[2])])
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        harness
            .upload(Some("B"), vec![chunk(&[3])])
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    assert!(harness.playback.chunks().is_empty());
    assert!(harness.upload(Some("A"), vec![chunk(&[4])]).await.unwrap());
    assert_eq!(harness.playback.chunks(), vec![(vec![4], 24_000)]);
    assert_eq!(
        harness
            .upload(Some("A"), vec![chunk(&[5])])
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_primes_choose_one_session_without_queueing_or_crossing_audio() {
    let harness = Harness::new().await;
    let (a, b) = tokio::join!(
        harness.prime("A", false, 16_000),
        harness.prime("B", false, 24_000)
    );
    let (winner, loser, sample_rate) = match (a, b) {
        (Ok(()), Err(error)) => {
            assert_eq!(error.code(), Code::FailedPrecondition);
            ("A", "B", 16_000)
        }
        (Err(error), Ok(())) => {
            assert_eq!(error.code(), Code::FailedPrecondition);
            ("B", "A", 24_000)
        }
        other => panic!("exactly one prime should win: {other:?}"),
    };
    assert_eq!(
        harness
            .upload(Some(loser), vec![chunk(&[1])])
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    assert!(
        harness
            .upload(Some(winner), vec![chunk(&[2])])
            .await
            .unwrap()
    );
    assert_eq!(harness.playback.chunks(), vec![(vec![2], sample_rate)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_upload_is_rejected_while_the_original_stream_keeps_playing() {
    let harness = Harness::new().await;
    harness.prime("A", false, 24_000).await.unwrap();
    let (tx, task) = harness.open_upload("A");
    tx.send(chunk(&[1])).await.unwrap();
    harness.playback.wait_for_chunks(1).await;
    assert_eq!(
        harness
            .upload(Some("A"), vec![chunk(&[9])])
            .await
            .unwrap_err()
            .code(),
        Code::AlreadyExists
    );
    tx.send(chunk(&[2])).await.unwrap();
    drop(tx);
    assert!(timeout(RPC_DEADLINE, task).await.unwrap().unwrap().unwrap());
    assert_eq!(
        harness.playback.chunks(),
        vec![(vec![1], 24_000), (vec![2], 24_000)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_an_open_upload_without_waiting_for_another_chunk() {
    let harness = Harness::new().await;
    harness.prime("A", false, 24_000).await.unwrap();
    let (tx, task) = harness.open_upload("A");
    tx.send(chunk(&[1])).await.unwrap();
    harness.playback.wait_for_chunks(1).await;
    harness.stop().await;
    cancelled(task).await;
    // Keep the producer alive until after the cancellation response is observed.
    drop(tx);
    harness.prime("B", false, 16_000).await.unwrap();
    assert!(harness.upload(Some("B"), vec![chunk(&[2])]).await.unwrap());
    assert_eq!(
        harness.playback.chunks(),
        vec![(vec![1], 24_000), (vec![2], 16_000)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupting_prime_cancels_the_old_stream_and_preserves_the_new_session() {
    let harness = Harness::new().await;
    harness.prime("A", false, 24_000).await.unwrap();
    let (tx, task) = harness.open_upload("A");
    tx.send(chunk(&[1])).await.unwrap();
    harness.playback.wait_for_chunks(1).await;
    harness.prime("B", true, 16_000).await.unwrap();
    cancelled(task).await;
    drop(tx);
    assert_eq!(
        harness
            .upload(Some("A"), vec![chunk(&[9])])
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    assert!(harness.upload(Some("B"), vec![chunk(&[2])]).await.unwrap());
    assert_eq!(
        harness.playback.chunks(),
        vec![(vec![1], 24_000), (vec![2], 16_000)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_estimated_drain_returns_cancelled_instead_of_accepted() {
    let harness = Harness::new().await;
    harness.prime("A", false, 1_000).await.unwrap();
    let (tx, task) = harness.open_upload("A");
    tx.send(chunk(&vec![1; 10_000])).await.unwrap();
    drop(tx);
    harness.playback.wait_for_chunks(1).await;
    harness.stop().await;
    cancelled(task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_pcm_releases_its_session_without_blocking_the_next_request() {
    let harness = Harness::new().await;
    harness.prime("A", false, 24_000).await.unwrap();
    let mut invalid = chunk(&[1]);
    invalid.opus_data.pop();
    assert_eq!(
        harness
            .upload(Some("A"), vec![invalid])
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert!(harness.playback.chunks().is_empty());
    harness.prime("B", false, 24_000).await.unwrap();
    assert!(harness.upload(Some("B"), vec![chunk(&[2])]).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnected_upload_releases_its_session_without_requiring_a_stop() {
    let harness = Harness::new().await;
    let mut events = harness.event_bus.subscribe();
    harness.prime("A", false, 24_000).await.unwrap();
    let (tx, task) = harness.open_upload("A");
    tx.send(chunk(&[1])).await.unwrap();
    harness.playback.wait_for_chunks(1).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    timeout(RPC_DEADLINE, async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                ModuleEvent::PlaybackFinished { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("a disconnected upload must release its playback session");
    drop(tx);

    harness.prime("B", false, 24_000).await.unwrap();
    assert!(harness.upload(Some("B"), vec![chunk(&[2])]).await.unwrap());
    assert_eq!(
        harness.playback.chunks(),
        vec![(vec![1], 24_000), (vec![2], 24_000)]
    );
}
