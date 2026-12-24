//! One Gemini Live WebSocket and its private protocol state per authorized
//! connection generation. There is no resume, replay or batch fallback.
//! https://aistudio.google.com/api-reference/live/bidi-generate-content

mod wire;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use futures::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Error as WsError, Message, client::IntoClientRequest, handshake::client::Request,
        http::HeaderValue, protocol::WebSocketConfig,
    },
};
use tokio_util::sync::CancellationToken;

use super::{Credential, ToolCall, ToolDefinition, ToolResult};
use crate::config::{GeminiProviderSection, LlmProviderProfileRef, validate_provider};

const PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const PRESSURE_TIMEOUT: Duration = Duration::from_secs(2);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

pub const TX_LIMIT: usize = 4;
pub const RX_LIMIT: usize = 16;
pub const PACKET_LIMIT: usize = 1 << 20;
pub const SESSION_LIMIT: usize = 32;
static SESSIONS: Semaphore = Semaphore::const_new(SESSION_LIMIT);

pub enum LiveInput {
    Start,
    Audio(Vec<u8>),
    Video(Vec<u8>),
    Image(Vec<u8>),
    Text(String),
    End,
    Results(Vec<(String, ToolResult)>),
}

pub enum LiveEvent {
    Audio(Vec<u8>),
    Text(String),
    InputTranscript(String),
    OutputTranscript(String),
    Calls(Vec<ToolCall>),
    Cancelled(Vec<String>),
    Interrupted,
    Complete,
}

fn fingerprint(credential: &Credential) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(credential.value.as_bytes()).into()
}

pub(crate) fn credential_digest(reference: &str) -> Result<[u8; 32]> {
    Ok(fingerprint(&Credential::resolve(reference)?))
}

pub fn active_sessions() -> usize {
    SESSION_LIMIT - SESSIONS.available_permits()
}

/// Current and peak application-queue occupancy in WebSocket messages and
/// serialized payload bytes. Includes the active write and partially consumed replies.
/// The reader can additionally hold one bounded message while backpressured.
#[derive(Default, Debug, Clone, Copy)]
pub struct LiveStats {
    /// Both depths are sampled together, including in-flight messages.
    pub tx_current: usize,
    pub rx_current: usize,
    pub tx_bytes: usize,
    pub rx_bytes: usize,
    pub tx_peak: usize,
    pub tx_bytes_peak: usize,
    pub rx_peak: usize,
    pub rx_bytes_peak: usize,
}

#[derive(Default)]
struct Gauge {
    messages: usize,
    bytes: usize,
    peak: usize,
    bytes_peak: usize,
}

#[derive(Clone)]
struct Budget {
    slots: Arc<Semaphore>,
    count: Arc<Mutex<Gauge>>,
}

impl Budget {
    fn new(limit: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(limit)),
            count: Arc::default(),
        }
    }

    async fn reserve(&self) -> OwnedSemaphorePermit {
        self.slots
            .clone()
            .acquire_owned()
            .await
            .expect("budget stays open")
    }
}

struct Charge {
    count: Arc<Mutex<Gauge>>,
    bytes: usize,
    _slot: OwnedSemaphorePermit,
}

impl Charge {
    fn new(budget: &Budget, bytes: usize, slot: OwnedSemaphorePermit) -> Self {
        let mut g = budget.count.lock().unwrap();
        g.messages += 1;
        g.bytes += bytes;
        g.peak = g.peak.max(g.messages);
        g.bytes_peak = g.bytes_peak.max(g.bytes);
        Self {
            count: budget.count.clone(),
            bytes,
            _slot: slot,
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut g = self.count.lock().unwrap();
        g.messages -= 1;
        g.bytes -= self.bytes;
    }
}

struct Write {
    intent: wire::Intent,
    packet: Message,
    sent: oneshot::Sender<()>,
    _charge: Charge,
}

struct Reply {
    events: VecDeque<LiveEvent>,
    _charge: Charge,
}

#[derive(Clone)]
pub struct LiveSender {
    queue: mpsc::Sender<Write>,
    stop: CancellationToken,
    failure: Arc<OnceLock<String>>,
    tx: Budget,
    rx_count: Arc<Mutex<Gauge>>,
}

impl LiveSender {
    /// The sender retains only RX counters, so callers can verify release after
    /// the session and its receive queue have been dropped.
    pub fn stats(&self) -> LiveStats {
        let tx = self.tx.count.lock().unwrap();
        let rx = self.rx_count.lock().unwrap();
        LiveStats {
            tx_current: tx.messages,
            rx_current: rx.messages,
            tx_bytes: tx.bytes,
            rx_bytes: rx.bytes,
            tx_peak: tx.peak,
            tx_bytes_peak: tx.bytes_peak,
            rx_peak: rx.peak,
            rx_bytes_peak: rx.bytes_peak,
        }
    }

    fn error(&self) -> anyhow::Error {
        anyhow!(
            "{}",
            self.failure
                .get()
                .map(String::as_str)
                .unwrap_or("Live connection closed")
        )
    }

    /// Success means a complete WebSocket write, never proof of remote
    /// processing. Abandoning an unconfirmed write invalidates this socket.
    pub async fn send(&self, input: LiveInput) -> Result<()> {
        let guard = self.stop.drop_guard_ref();
        if self.stop.is_cancelled() {
            return Err(self.error());
        }
        let permit = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(self.error()),
            result = timeout(WRITE_TIMEOUT, self.tx.reserve()) => result.context("Live send queue stalled")?,
        };
        let (intent, packet) = wire::encode(input)?;
        let (sent, ack) = oneshot::channel();
        self.queue
            .try_send(Write {
                intent,
                _charge: Charge::new(&self.tx, packet.len(), permit),
                packet,
                sent,
            })
            .map_err(|_| self.error())?;
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(self.error()),
            result = timeout(WRITE_TIMEOUT, ack) => result.context("Live send deadline exceeded")?.map_err(|_|self.error())?,
        }
        guard.disarm();
        Ok(())
    }
}

pub struct RealtimeSession {
    sender: LiveSender,
    replies: mpsc::Receiver<Reply>,
    current: Option<Reply>,
    task: JoinHandle<()>,
}

impl RealtimeSession {
    pub async fn connect(
        base_url: &str,
        model: &str,
        credential_env: &str,
        system: &str,
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<Self> {
        let target = request(base_url, credential_env)?;
        Self::open(target, model, system, tools, cancel).await
    }

    pub(crate) async fn connect_bound(
        binding: &crate::deployment::LiveBinding,
        system: &str,
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<Self> {
        let target = request(&binding.endpoint, &binding.credential_env)?;
        // Compare the exact credential attached to this HTTP upgrade. An
        // environment change between admission and setup cannot rebind it.
        ensure!(
            fingerprint(&target.1) == binding.credential_digest,
            "Live deployment credential changed"
        );
        Self::open(target, &binding.model, system, tools, cancel).await
    }

    async fn open(
        target: (Request, Credential),
        model: &str,
        system: &str,
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<Self> {
        ensure!(
            crate::config::LiveConfig::valid_model(model),
            "unsupported Live model or mode"
        );
        let permit = SESSIONS
            .try_acquire()
            .context("Live connection limit reached")?;
        let stop = cancel.child_token();
        let (socket, credential) = tokio::select! {
            biased;
            _ = stop.cancelled() => bail!("Live setup cancelled"),
            result = timeout(SETUP_TIMEOUT, connect(target, model, system, tools)) =>
                result.context("Live setup deadline exceeded")??,
        };

        // Permits are held until a write finishes or the last event of a
        // packet is consumed, including time outside the channel.
        let (queue, writes) = mpsc::channel(TX_LIMIT);
        let (events, replies) = mpsc::channel(RX_LIMIT);
        let failure = Arc::new(OnceLock::new());
        let counter = Budget::new(RX_LIMIT);
        let sender = LiveSender {
            queue,
            stop: stop.clone(),
            failure: failure.clone(),
            tx: Budget::new(TX_LIMIT),
            rx_count: counter.count.clone(),
        };
        let protocol = Mutex::new(wire::Protocol::new(tools));
        // The split futures are independently polled. Neither holds a lock
        // while awaiting the network, a queue slot or application work.
        let task = tokio::spawn(async move {
            let _permit = permit;
            let _guard = stop.drop_guard_ref();
            let (mut sink, source) = socket.split();
            let mut writing = false;
            let end = tokio::select! {
                biased;
                _ = stop.cancelled() => Ok(()),
                result = read(source, events, &protocol, &counter, &credential) => result,
                result = write(&mut sink, writes, &protocol, &credential, &mut writing, &stop) => result,
            };
            if let Err(e) = end {
                let _ = failure.set(e.to_string());
            }
            stop.cancel();
            // Never flush a partially written media packet on revocation.
            if !writing {
                let _ = timeout(Duration::from_millis(100), sink.close()).await;
            }
        });
        Ok(Self {
            sender,
            replies,
            current: None,
            task,
        })
    }

    pub fn sender(&self) -> LiveSender {
        self.sender.clone()
    }

    pub fn stats(&self) -> LiveStats {
        self.sender.stats()
    }

    /// Cancellation safe. A lost select race cannot discard a decoded event.
    pub async fn recv(&mut self) -> Result<LiveEvent> {
        loop {
            if self.sender.stop.is_cancelled() {
                return Err(self.sender.error());
            }
            if let Some(reply) = &mut self.current {
                let event = reply.events.pop_front().expect("nonempty Live packet");
                if reply.events.is_empty() {
                    self.current = None;
                }
                return Ok(event);
            }
            self.current = Some(tokio::select! {
                biased;
                _ = self.sender.stop.cancelled() => return Err(self.sender.error()),
                reply = self.replies.recv() => reply.ok_or_else(|| self.sender.error())?,
            });
        }
    }

    pub async fn close(mut self) {
        self.sender.stop.cancel();
        let _ = (&mut self.task).await;
    }
}

impl Drop for RealtimeSession {
    fn drop(&mut self) {
        self.sender.stop.cancel();
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn request(base_url: &str, credential_env: &str) -> Result<(Request, Credential)> {
    let provider = GeminiProviderSection {
        base_url: base_url.to_owned(),
        credential_env: credential_env.to_owned(),
        health_probe_enabled: false,
    };
    validate_provider("live", LlmProviderProfileRef::Gemini(&provider))?;
    let mut url =
        rig_reqwest::reqwest::Url::parse(base_url).map_err(|_| anyhow!("invalid Live endpoint"))?;
    ensure!(url.path() == "/", "Live endpoint requires an origin only");
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| anyhow!("invalid Live scheme"))?;
    url.set_path(PATH);
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| anyhow!("invalid Live origin"))?;
    let credential = Credential::resolve(credential_env)?;
    if !credential.value.is_empty() {
        let mut key = HeaderValue::from_str(&credential.value)
            .map_err(|_| anyhow!("invalid Live credential"))?;
        key.set_sensitive(true);
        request.headers_mut().insert("x-goog-api-key", key);
    }
    Ok((request, credential))
}

fn tls_connector() -> Result<Connector> {
    // This workspace enables both ring and aws-lc. Avoid implicit provider
    // selection and avoid changing the process-wide TLS provider.
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("Live TLS setup failed")?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

async fn connect(
    (request, credential): (Request, Credential),
    model: &str,
    system: &str,
    tools: &[ToolDefinition],
) -> Result<(Socket, Credential)> {
    credential.check()?;
    let setup = wire::setup(model, system, tools)?;
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(PACKET_LIMIT + 1024)
        .max_frame_size(Some(PACKET_LIMIT))
        .max_message_size(Some(PACKET_LIMIT));
    let tls = if request.uri().scheme_str() == Some("wss") {
        tls_connector()?
    } else {
        Connector::Plain
    };
    let (mut socket, _) = connect_async_tls_with_config(request, Some(config), true, Some(tls))
        .await
        .map_err(|_| anyhow!("Live WebSocket connection rejected"))?;
    credential.check()?;
    socket
        .send(setup)
        .await
        .map_err(|_| anyhow!("Live setup write failed"))?;
    let message = next_message(&mut socket).await?;
    wire::accept_setup(&message.into_data())?;
    credential.check()?;
    Ok((socket, credential))
}

async fn next_message(
    stream: &mut (impl futures::Stream<Item = Result<Message, WsError>> + Unpin),
) -> Result<Message> {
    loop {
        match stream.next().await {
            Some(Ok(packet @ (Message::Text(_) | Message::Binary(_)))) => return Ok(packet),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Close(_))) | None => bail!("Live peer disconnected"),
            _ => bail!("Live WebSocket read failed"),
        }
    }
}

async fn read(
    mut source: SplitStream<Socket>,
    events: mpsc::Sender<Reply>,
    protocol: &Mutex<wire::Protocol>,
    counter: &Budget,
    credential: &Credential,
) -> Result<()> {
    loop {
        let message = timeout(IDLE_TIMEOUT, next_message(&mut source))
            .await
            .context("Live read deadline exceeded")??;
        credential.check()?;
        let bytes = message.into_data();
        let decoded = protocol.lock().unwrap().incoming(&bytes)?;
        if !decoded.is_empty() {
            let slot = timeout(PRESSURE_TIMEOUT, counter.reserve())
                .await
                .context("Live consumer stalled")?;
            events
                .try_send(Reply {
                    events: decoded,
                    _charge: Charge::new(counter, bytes.len(), slot),
                })
                .map_err(|_| anyhow!("Live consumer closed"))?;
        }
    }
}

async fn write(
    sink: &mut SplitSink<Socket, Message>,
    mut queue: mpsc::Receiver<Write>,
    protocol: &Mutex<wire::Protocol>,
    credential: &Credential,
    writing: &mut bool,
    stop: &CancellationToken,
) -> Result<()> {
    while let Some(write) = queue.recv().await {
        ensure!(!stop.is_cancelled(), "Live write cancelled");
        credential.check()?;
        protocol.lock().unwrap().sending(write.intent)?;
        *writing = true;
        timeout(WRITE_TIMEOUT, sink.send(write.packet))
            .await
            .context("Live write deadline exceeded")?
            .map_err(|_| anyhow!("Live WebSocket write failed"))?;
        *writing = false;
        write
            .sent
            .send(())
            .map_err(|_| anyhow!("Live write acknowledgement abandoned"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
