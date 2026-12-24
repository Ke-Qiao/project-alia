//! Independent loopback peer for the Google v1beta BidiGenerateContent contract.
//! https://aistudio.google.com/api-reference/live
//! https://aistudio.google.com/docs/live-api/capabilities
//! No Alia codecs, model access, transcripts, or payloads in diagnostics.
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Callback, ErrorResponse, Request, Response},
        protocol::frame::{
            Frame,
            coding::{Data, OpCode},
        },
    },
};

const PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const MODEL: &str = "gemini-4-live";

pub struct Endpoint(TcpListener);
pub struct Peer(WebSocketStream<TcpStream>);

struct LoopbackUpgrade;

impl Callback for LoopbackUpgrade {
    fn on_request(self, req: &Request, response: Response) -> Result<Response, ErrorResponse> {
        assert!(req.uri().path() == PATH && req.uri().query().is_none());
        assert!(!req.headers().contains_key("authorization"));
        assert!(!req.headers().contains_key("x-goog-api-key"));
        Ok(response)
    }
}

#[track_caller]
pub fn bounded<T>(f: impl Future<Output = T>) -> impl Future<Output = T> {
    let location = std::panic::Location::caller();
    async move {
        tokio::time::timeout(Duration::from_secs(5), f)
            .await
            .unwrap_or_else(|_| panic!("loopback protocol deadline at {location}"))
    }
}

impl Endpoint {
    pub async fn bind() -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(16_384).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        Self(socket.listen(8).unwrap())
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.0.local_addr().unwrap())
    }

    pub async fn setup(&self) -> (Peer, Value) {
        let (socket, _) = bounded(self.0.accept()).await.unwrap();
        socket.set_nodelay(true).unwrap();
        let socket = bounded(accept_hdr_async(socket, LoopbackUpgrade))
            .await
            .expect("loopback websocket upgrade");
        let mut peer = Peer(socket);
        let packet = peer.next().await;
        let setup = &packet["setup"];
        assert_eq!(packet.as_object().unwrap().len(), 1);
        assert!(setup["model"] == "models/gemini-4-live");
        assert!(setup["generationConfig"]["responseModalities"] == json!(["AUDIO"]));
        let input = &setup["realtimeInputConfig"];
        assert!(input["automaticActivityDetection"]["disabled"] == true);
        assert!(
            input["activityHandling"].is_null()
                || input["activityHandling"] == "START_OF_ACTIVITY_INTERRUPTS"
        );
        assert!(setup["proactivity"]["proactiveVideo"] != true);
        assert!(setup.get("sessionResumption").is_none());
        (peer, setup.clone())
    }

    pub async fn accept(&self) -> (Peer, Value) {
        let (mut peer, setup) = self.setup().await;
        peer.send(json!({"setupComplete":{}})).await;
        (peer, setup)
    }

    pub async fn no_reconnect(&self) {
        assert!(
            tokio::time::timeout(Duration::from_millis(100), self.0.accept())
                .await
                .is_err(),
            "unexpected automatic connection"
        );
    }
}

impl Peer {
    pub async fn send_wire(&mut self, message: Message) {
        bounded(self.0.send(message)).await.expect("loopback write");
    }

    pub async fn send(&mut self, packet: Value) {
        self.send_wire(Message::text(packet.to_string())).await;
    }

    // RFC 6455 permits control frames, but not another data message, in
    // the middle of a fragment chain. Pong confirms receipt at each cut.
    pub async fn fragment(&mut self, index: u8, text: &str, last: bool) {
        let opcode = if index == 0 {
            Data::Text
        } else {
            Data::Continue
        };
        self.send_wire(Message::Frame(Frame::message(
            text.as_bytes().to_owned(),
            OpCode::Data(opcode),
            last,
        )))
        .await;
        if !last {
            self.barrier(index).await;
        }
    }

    pub async fn barrier(&mut self, index: u8) {
        self.send_wire(Message::Ping(vec![index].into())).await;
        assert!(
            matches!(self.read_wire().await, Some(Message::Pong(payload)) if payload.as_ref()==[index])
        );
    }

    pub async fn audio(&mut self, samples: &[u8]) {
        let data = STANDARD.encode(samples);
        self.send(
            json!({"serverContent":{"modelTurn":{"parts":[{"inlineData":{
                "mimeType":"audio/pcm;rate=24000","data": data
            }}]}}}),
        )
        .await;
    }

    pub async fn end(&mut self) {
        self.send(json!({"serverContent":{"turnComplete":true,"interactionStatus":"IDLE"}}))
            .await;
    }

    pub async fn read_wire(&mut self) -> Option<Message> {
        match bounded(self.0.next()).await {
            None | Some(Ok(Message::Close(_))) => None,
            Some(Ok(message)) => Some(message),
            Some(Err(tokio_tungstenite::tungstenite::Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            ))) => None,
            Some(Err(_)) => panic!("loopback websocket read error"),
        }
    }

    pub async fn next(&mut self) -> Value {
        let message = self.read_wire().await.expect("unexpected close");
        assert!(message.is_text() || message.is_binary());
        serde_json::from_slice(&message.into_data()).expect("client must send JSON")
    }

    pub async fn input(&mut self, field: &str) -> Value {
        let packet = self.next().await;
        assert_eq!(packet.as_object().unwrap().len(), 1);
        let input = packet["realtimeInput"]
            .as_object()
            .expect("missing realtimeInput");
        assert_eq!(input.len(), 1);
        input
            .get(field)
            .expect("unexpected realtimeInput kind")
            .clone()
    }

    pub async fn expect_blob(&mut self, kind: &str, bytes: &[u8]) {
        let blob = self.input(kind).await;
        let mime = match kind {
            "audio" => "audio/pcm;rate=16000",
            "video" => "image/jpeg",
            _ => panic!("unexpected blob kind"),
        };
        assert!(blob["mimeType"] == mime);
        let actual = STANDARD.decode(blob["data"].as_str().unwrap()).unwrap();
        assert_eq!(actual.len(), bytes.len());
        assert!(actual == bytes, "synthetic marker mismatch");
    }

    pub async fn closed(&mut self) {
        assert!(self.read_wire().await.is_none(), "unexpected extra upload");
    }
}

// Valid 8x8 baseline grayscale JPEG. The single DC coefficient encodes
// a different luminance for every marker, without using a camera or fixtures.
pub fn jpeg(marker: u8) -> Vec<u8> {
    assert!(marker < 32);
    let mut image = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
    image.extend([1; 64]);
    image.extend([0xff, 0xc0, 0, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
    for (table, symbol) in [(0, 9), (0x10, 0)] {
        image.extend([0xff, 0xc4, 0, 20, table, 1]);
        image.extend([0; 15]);
        image.push(symbol);
    }
    image.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0]);
    let dc = 256 + 8 * u16::from(marker);
    image.extend(((dc << 6) | 31).to_be_bytes());
    image.extend([0xff, 0xd9]);
    image
}

pub fn pcm(marker: i16, samples: usize) -> Vec<u8> {
    (0..samples)
        .flat_map(|n| if n % 80 < 40 { marker } else { -marker }.to_le_bytes())
        .collect()
}
