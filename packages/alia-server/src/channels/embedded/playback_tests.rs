use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use alia_proto::audio::audio_stream_server::{AudioStream, AudioStreamServer};
use alia_proto::audio::{
    AudioFrame, AudioUploadResponse, PlayDirectResponseResponse, PlaybackControlResponse,
};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Server;
use tonic::{Response, Status};

#[derive(Clone, Copy)]
enum Reply {
    Accept,
    RejectUpload,
    EmptyPrime,
    CancelUpload,
}

struct MockAudio {
    reply: Reply,
    primed: Arc<Mutex<Vec<String>>>,
    uploads: Arc<AtomicUsize>,
    upload_started: Arc<Notify>,
}

#[tonic::async_trait]
impl AudioStream for MockAudio {
    async fn upload_audio(
        &self,
        request: Request<tonic::Streaming<AudioChunk>>,
    ) -> Result<Response<AudioUploadResponse>, Status> {
        let id = request
            .metadata()
            .get(PLAYBACK_REQUEST_ID_HEADER)
            .expect("server must attach the playback request identity")
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(self.primed.lock().await.last(), Some(&id));
        self.uploads.fetch_add(1, Ordering::SeqCst);
        self.upload_started.notify_one();
        match self.reply {
            Reply::RejectUpload => {
                return Ok(Response::new(AudioUploadResponse { accepted: false }));
            }
            Reply::CancelUpload => return Err(Status::cancelled("playback stopped")),
            _ => {}
        }
        let mut stream = request.into_inner();
        if stream.message().await?.is_none() {
            return Err(Status::cancelled("upload ended before its first PCM chunk"));
        }
        while stream.message().await?.is_some() {}
        Ok(Response::new(AudioUploadResponse { accepted: true }))
    }

    type PlayAudioStream = ReceiverStream<Result<AudioChunk, Status>>;

    async fn play_audio(
        &self,
        request: Request<PlayAudioRequest>,
    ) -> Result<Response<Self::PlayAudioStream>, Status> {
        let request = request.into_inner();
        assert!(!request.request_id.is_empty());
        self.primed.lock().await.push(request.request_id);
        let (tx, rx) = mpsc::channel(1);
        if !matches!(self.reply, Reply::EmptyPrime) {
            tx.send(Ok(AudioChunk {
                encoding: request.encoding,
                ..Default::default()
            }))
            .await
            .unwrap();
        }
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn stop_playback(
        &self,
        _request: Request<StopPlaybackRequest>,
    ) -> Result<Response<PlaybackControlResponse>, Status> {
        Ok(Response::new(PlaybackControlResponse { accepted: true }))
    }

    async fn play_direct_response(
        &self,
        _request: Request<PlayDirectResponseRequest>,
    ) -> Result<Response<PlayDirectResponseResponse>, Status> {
        Err(Status::unimplemented("unused"))
    }

    type BiDirectionalAudioStream = ReceiverStream<Result<AudioFrame, Status>>;

    async fn bi_directional_audio(
        &self,
        _request: Request<tonic::Streaming<AudioFrame>>,
    ) -> Result<Response<Self::BiDirectionalAudioStream>, Status> {
        Err(Status::unimplemented("unused"))
    }
}

struct Harness {
    channel: EmbeddedChannel,
    uploads: Arc<AtomicUsize>,
    upload_started: Arc<Notify>,
    server: JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Harness {
    async fn new(reply: Reply) -> Self {
        let uploads = Arc::new(AtomicUsize::new(0));
        let upload_started = Arc::new(Notify::new());
        let service = MockAudio {
            reply,
            primed: Arc::new(Mutex::new(Vec::new())),
            uploads: uploads.clone(),
            upload_started: upload_started.clone(),
        };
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
        let client = AudioStreamClient::connect(endpoint.clone()).await.unwrap();
        let mut channel = EmbeddedChannel::new(
            EmbeddedChannelConfig {
                id: "test-device".to_string(),
                endpoint,
                discovery_service_name: String::new(),
                discovery_timeout_sec: 1,
                reconnect_interval_sec: 1,
                reconnect_max_backoff_sec: 1,
                grpc_timeout_sec: 1,
                voice_turn_interrupt_enabled: true,
                cancel_streaming_tts_on_interrupt: true,
                discard_interrupted_turn_history: true,
            },
            EventBus::new(16),
        );
        channel.signing_key = Some(SigningKey::from_bytes(&[7; 32]));
        *channel.audio_client.write().await = Some(client);
        Self {
            channel,
            uploads,
            upload_started,
            server,
        }
    }

    async fn send(&self, streaming: bool) -> anyhow::Result<()> {
        let target = ChannelTarget {
            user_id: "test-user".to_string(),
        };
        if streaming {
            self.channel
                .send_audio_stream(&target, Box::pin(tokio_stream::iter([Ok(payload())])))
                .await
        } else {
            self.channel.send_audio(&target, payload()).await
        }
    }
}

fn payload() -> AudioPayload {
    AudioPayload {
        data: vec![1, 0, 2, 0],
        sample_rate: 24_000,
        channels: 1,
        format: AudioFormat::Pcm16,
    }
}

#[tokio::test]
async fn both_send_paths_bind_uploads_to_their_primed_request() {
    let harness = Harness::new(Reply::Accept).await;
    harness.send(false).await.unwrap();
    harness.send(true).await.unwrap();
    assert_eq!(harness.uploads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn both_send_paths_reject_false_upload_acceptance() {
    let harness = Harness::new(Reply::RejectUpload).await;
    for streaming in [false, true] {
        let error = harness.send(streaming).await.unwrap_err();
        assert!(error.to_string().contains("rejected the playback upload"));
    }
}

#[tokio::test]
async fn empty_prime_ack_does_not_send_any_pcm() {
    let harness = Harness::new(Reply::EmptyPrime).await;
    for streaming in [false, true] {
        let error = harness.send(streaming).await.unwrap_err();
        assert!(error.to_string().contains("did not acknowledge"));
    }
    assert_eq!(harness.uploads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancelled_upload_does_not_wait_for_the_next_tts_chunk() {
    let harness = Harness::new(Reply::CancelUpload).await;
    let (tx, rx) = mpsc::channel(1);
    tx.send(Ok(payload())).await.unwrap();
    let target = ChannelTarget {
        user_id: "test-user".to_string(),
    };
    let error = timeout(
        Duration::from_secs(2),
        harness
            .channel
            .send_audio_stream(&target, Box::pin(ReceiverStream::new(rx))),
    )
    .await
    .expect("cancellation must not wait for the TTS producer")
    .unwrap_err();
    assert!(error.to_string().contains("playback stopped"));
    timeout(Duration::from_secs(2), tx.closed())
        .await
        .expect("the cancelled PCM producer should release the TTS stream");
}

#[tokio::test]
async fn dropping_streaming_delivery_releases_the_tts_producer() {
    let harness = Harness::new(Reply::Accept).await;
    let (tx, rx) = mpsc::channel(1);
    tx.send(Ok(payload())).await.unwrap();
    let target = ChannelTarget {
        user_id: "test-user".to_string(),
    };
    let mut delivery = Box::pin(
        harness
            .channel
            .send_audio_stream(&target, Box::pin(ReceiverStream::new(rx))),
    );
    timeout(Duration::from_secs(2), async {
        tokio::select! {
            result = &mut delivery => panic!("delivery finished before cancellation: {result:?}"),
            _ = harness.upload_started.notified() => {}
        }
    })
    .await
    .expect("the delivery must reach the upload RPC");

    // Pipeline cancellation and timeout drop the delivery future without
    // receiving an UploadAudio result. The producer must be dropped too.
    drop(delivery);
    timeout(Duration::from_secs(2), tx.closed())
        .await
        .expect("dropping a delivery must release its pending TTS stream");
}
