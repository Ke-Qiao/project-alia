use super::super::transport::{attach_voice_auth, voice_auth, voice_connection};
use super::*;
use crate::binding::{BindingData, BindingManager};
use alia_core::{
    delivery::VoiceScope, output_control::VOICE_CONTRACT_VERSION, playback_control::MAX_HOLD_MS,
};
use alia_proto::voice::{
    DeviceFrame, OpenSession, RefreshAuth, SessionEvent, device_frame::Payload, session_event,
    voice_session_client::VoiceSessionClient,
};
use std::path::PathBuf;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use uuid::Uuid;

pub(in crate::module::speech) struct Port {
    open: mpsc::Sender<Open>,
    available: Arc<Semaphore>,
}
struct Open {
    binding: BindingData,
    reply: oneshot::Sender<Result<LiveSession>>,
    permit: OwnedSemaphorePermit,
}

#[derive(Clone)]
struct Owner {
    boot: String,
    channel: String,
    key: PathBuf,
    device: String,
    binding: Arc<BindingManager>,
}

impl SpeechPipeline {
    /// Local runtime capability, never exported by CaptureControl.
    pub async fn open_live(&self) -> Result<LiveSession> {
        let binding = self.binding.status().await;
        let (reply, ready) = oneshot::channel();
        {
            let task = self.task.lock().await;
            let port = task
                .as_ref()
                .and_then(|t| t.live.as_ref())
                .context("Live requires a running live_manual pipeline")?;
            let permit = port
                .available
                .clone()
                .try_acquire_owned()
                .context("Live session already open")?;
            port.open
                .try_send(Open {
                    binding,
                    reply,
                    permit,
                })
                .map_err(|_| anyhow::anyhow!("Live pipeline unavailable"))?;
        }
        ready.await.context("Live handshake cancelled")?
    }
}

pub(in crate::module::speech) fn start(pipeline: &SpeechPipeline) -> SpeechTask {
    let owner = Owner {
        boot: pipeline.device_boot_id.clone(),
        channel: pipeline.speech_config.channel_id.clone(),
        key: pipeline.keypair_path.clone(),
        device: pipeline.device_id.clone(),
        binding: pipeline.binding.clone(),
    };
    let device = pipeline.microphone.clone();
    let keywords = pipeline.live_keywords.then(|| pipeline.wakeword.clone());
    let playback = pipeline.playback_session.clone();
    let cancel = pipeline.cancel_token.child_token();
    let runtime = cancel.clone();
    let (open, mut requests) = mpsc::channel::<Open>(1);
    let handle = tokio::spawn(async move {
        loop {
            let request = tokio::select! {
                biased;
                _ = runtime.cancelled() => break,
                request = requests.recv() => match request { Some(r) => r, None => break }
            };
            let shared = Arc::new(Shared::new(
                playback.clone(),
                runtime.child_token(),
                keywords.is_some(),
            ));
            let boot = Uuid::parse_str(&owner.boot).expect("device boot UUID");
            let mut mic = tokio::spawn(microphone::run(
                shared.clone(),
                boot,
                device.clone(),
                keywords.clone(),
            ));
            let shutdown = playback.shutdown_token();
            let mut joined = None;
            let result = tokio::select! {
                biased;
                _ = shared.cancel.cancelled() => Ok(()),
                _ = shutdown.cancelled() => Ok(()),
                result = owner.exchange(request.binding, shared.clone(), request.reply) => result,
                result = &mut mic => {
                    joined = Some(result);
                    Ok(())
                }
            };
            shared.close();
            let retired = playback.close_capture(&shared.capture);
            let audio = match joined {
                Some(result) => result,
                None => mic.await,
            }
            .context("joining Live microphone")
            .and_then(|result| result);
            while shared.lock().status.capturing {
                shared.camera_idle.notified().await;
            }
            let cleanup = playback.wait_capture_retired(&shared.capture).await;
            if result
                .and(retired.map(drop))
                .and(audio)
                .and(cleanup)
                .is_err()
            {
                shared.lock().failed = true;
                tracing::warn!(
                    "Live session ended with a connection or device error; fresh grants required"
                );
            }
            drop(request.permit);
            shared.finished.cancel();
        }
    });
    SpeechTask {
        cancel,
        handle,
        live: Some(Port {
            open,
            available: Arc::new(Semaphore::new(1)),
        }),
    }
}

#[cfg(test)]
mod tests;

fn frame(payload: Payload) -> DeviceFrame {
    DeviceFrame {
        payload: Some(payload),
    }
}

impl Owner {
    fn outgoing(
        self,
        original: BindingData,
        shared: Arc<Shared>,
    ) -> impl futures::Stream<Item = DeviceFrame> + Send + 'static {
        async_stream::stream! {
            let _stop = shared.cancel.clone().drop_guard();
            yield frame(Payload::Open(OpenSession {
                protocol_version: VOICE_CONTRACT_VERSION, device_boot_id:self.boot, channel_id:self.channel,
                software_hold:true, max_hold_ms:MAX_HOLD_MS, live:true, ..Default::default()
            }));
            let interval = Duration::from_secs(120);
            let mut auth = tokio::time::interval_at(Instant::now()+interval, interval);
            loop {
                tokio::select! {
                    biased;
                    _ = shared.cancel.cancelled() => return,
                    _ = auth.tick() => {
                        let Ok(auth) = voice_auth(&self.device, &self.key) else {return};
                        yield frame(Payload::RefreshAuth(RefreshAuth{bearer_token:auth.token}));
                    }
                    _ = shared.writer.notified() => {
                        loop {
                            let next = self.binding.with_current_binding(&original, || shared.pop()).await;
                            match next {
                                Ok(Some(live)) => yield frame(Payload::Live(live)),
                                Ok(None) => break,
                                Err(_) => return,
                            }
                        }
                    }
                }
            }
        }
    }

    async fn exchange(
        &self,
        original: BindingData,
        shared: Arc<Shared>,
        reply: oneshot::Sender<Result<LiveSession>>,
    ) -> Result<()> {
        let (endpoint, auth) = voice_connection(&original, &self.device, &self.key)?;
        let stream = self.clone().outgoing(original.clone(), shared.clone());
        let (mut incoming, mut scope) = tokio::time::timeout(Duration::from_secs(5), async {
            let mut client = VoiceSessionClient::connect(endpoint)
                .await?
                .max_encoding_message_size(513 * 1024)
                .max_decoding_message_size(64 * 1024);
            let mut request = tonic::Request::new(stream);
            attach_voice_auth(request.metadata_mut(), &auth, &self.channel)?;
            let mut incoming = client.stream(request).await?.into_inner();
            let first = incoming
                .message()
                .await?
                .context("Live stream closed before Ready")?;
            let scope = self
                .binding
                .with_current_binding(&original, || self.activate(&shared, first))
                .await?;
            Ok::<_, anyhow::Error>((incoming, scope))
        })
        .await??;
        reply
            .send(Ok(LiveSession(shared.clone())))
            .map_err(|_| anyhow::anyhow!("Live caller cancelled"))?;
        let mut watchdog = tokio::time::interval(Duration::from_millis(25));
        let mut previous = None;
        loop {
            tokio::select! {
                biased;
                _ = watchdog.tick() => {
                    self.binding.with_current_binding(&original, || shared.current()?.check()).await?;
                }
                event = incoming.message() => {
                    let event = event?.context("Live peer disconnected")?;
                    self.binding.with_current_binding(&original, || {
                        ensure!(event.device_boot_id == self.boot && event.session_id == scope.session_id.to_string(), "Live identity changed");
                        let mut s = shared.current()?;
                        match event.payload {
                            Some(session_event::Payload::TaskAdmitted(task)) => {
                                let (seq,kind) = s.admissions.pop_front().context("unexpected Live admission")?;
                                let id = Uuid::parse_str(&task.task_id)?;
                                ensure!(!id.is_nil() && seq == task.through_sequence && event.generation_epoch == scope.generation_epoch + 1, "Live admission mismatch");
                                if kind == Kind::Correct {
                                    ensure!(task.revision > 1 && previous == Some((id,task.revision-1)), "Live correction mismatch");
                                } else {
                                    ensure!(task.revision == 1, "invalid Live task revision");
                                }
                                previous = Some((id,task.revision));
                                scope.generation_epoch = event.generation_epoch;
                                s.status.admitted += 1;
                                shared.playback.fence(&scope,false)?;
                            }
                            Some(session_event::Payload::Evidence(e)) => {
                                // Only the independent Playback.Control RPC may release a hold.
                                ensure!(event.generation_epoch == scope.generation_epoch && e.through_sequence <= s.status.sequence, "invalid Live evidence");
                            }
                            _ => bail!("unexpected Live event"),
                        }
                        Ok(())
                    }).await?;
                }
            }
        }
    }

    fn activate(&self, shared: &Shared, first: SessionEvent) -> Result<VoiceScope> {
        let Some(session_event::Payload::Ready(ready)) = first.payload else {
            bail!("Live Ready missing");
        };
        ensure!(
            first.device_boot_id == self.boot
                && first.generation_epoch == 1
                && ready.live
                && ready.protocol_version == VOICE_CONTRACT_VERSION
                && ready.software_hold
                && !ready.initiative_admission
                && ready.initiative_capture_gate_version == 0
                && !ready.dialogue_tasks
                && ready.sample_rate_hz == 16000
                && ready.channels == 1
                && ready.max_frame_samples == 1600,
            "incompatible Live Ready"
        );
        let scope = VoiceScope {
            session_id: first.session_id.parse()?,
            device_boot_id: self.boot.parse()?,
            generation_epoch: 1,
        };
        shared
            .playback
            .accept_capture(&shared.capture, 0, false, || Ok(()))?;
        shared
            .playback
            .activate_with_capture(&scope, shared.capture.clone(), ready.max_hold_ms)?;
        let mut s = shared.lock();
        s.origin = Some(Instant::now());
        s.status.connected = true;
        Ok(scope)
    }
}
