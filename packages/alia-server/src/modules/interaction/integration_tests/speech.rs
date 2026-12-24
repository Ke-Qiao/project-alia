//! Production request and Live protocols, plus independent speech fault injection.
use super::*;
#[cfg(all(feature = "llm-openai", feature = "harness-rig"))]
mod live;
pub(super) fn wave(rate: u32, pcm: &[i16]) -> Vec<u8> {
    let n = (pcm.len() * 2) as u32;
    let mut wav = Vec::with_capacity(n as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(n + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&n.to_le_bytes());
    wav.extend(pcm.iter().flat_map(|v| v.to_le_bytes()));
    wav
}

use super::super::{
    speech::{NativeReply, SpeechOutput},
    voice_input::VoiceAudio,
};
use crate::{
    agent_runner::{ModelTurnContinuity, ModelTurnResponse, RunnerMessage},
    modules::delivery::{audio::ResponseAudioBudget, transport::AudioSource},
    providers::adapter::ToolCall,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
#[cfg(feature = "llm-gemini")]
use serde_json::Value;
use serde_json::json;
use std::sync::atomic::AtomicUsize;

const OWNER: Uuid = Uuid::from_u128(42);
const SOURCE: &[i16] = &[161, 0, 0, -3, 11, i16::MAX, i16::MIN];
const FINAL: &[i16] = &[-1, 12, 29, 0, 0, 12, -19, 1024, 1013];

fn direct(f: &Fixture, transcript: &str) -> RecognizedVoiceInput {
    let mut request = input(transcript);
    request.user_id = OWNER.to_string();
    request.source_received_at = chrono::Utc::now();
    attach_output(&f.modules, f.output.clone(), &mut request);
    request.audio = Some(VoiceAudio::direct(&request, SOURCE));
    request
}

async fn send(f: &Fixture, request: RecognizedVoiceInput) -> anyhow::Result<()> {
    voice::process_recognized_voice(
        request,
        &f.modules,
        &f.channels,
        &EventBus::new(16),
        &VoiceTurnRegistry::default(),
        false,
        &f.policy,
    )
    .await
}

async fn count(f: &Fixture, sql: &str) -> i64 {
    f.conversation
        .db
        .as_ref()
        .unwrap()
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT count(*) AS n FROM {sql}"),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap()
}

#[cfg(feature = "llm-gemini")]
mod production {
    use super::*;
    use crate::{config::ServerConfig, deployment::DeploymentManager};
    use axum::{Json, Router, http::Uri, response::IntoResponse, routing::post};

    mod autoflow;
    mod published;

    struct Wire {
        root: String,
        calls: Arc<Mutex<Vec<(String, Value)>>>,
        handler: tokio::task::JoinHandle<()>,
        first: Arc<tokio::sync::Notify>,
        resume: Arc<tokio::sync::Notify>,
        dir: tempfile::TempDir,
    }

    impl Drop for Wire {
        fn drop(&mut self) {
            self.handler.abort()
        }
    }

    impl Wire {
        async fn start(tools: bool) -> Self {
            let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let root = format!("http://{}", socket.local_addr().unwrap());
            let calls = Arc::new(Mutex::new(Vec::new()));
            let log = calls.clone();
            let first = Arc::new(tokio::sync::Notify::new());
            let resume = Arc::new(tokio::sync::Notify::new());
            let opened = first.clone();
            let release = resume.clone();
            let app = Router::new().fallback(post(move |uri:Uri,Json(body):Json<Value>|{
                let log = log.clone();
                let opened = opened.clone();
                let release = release.clone();
                async move {
                    let n = {
                        let mut log = log.lock().unwrap();
                        log.push((uri.path().to_owned(),body));
                        log.len()
                    };
                    if tools && n==1 { opened.notify_one(); release.notified().await; }
                    let answer = if tools && n<=2 {
                        json!({"functionCall":{"name":"memory_search","args":{"query":format!("fruit{n}"),"max_results":1,"layers":["core"]}},
                            "thoughtSignature":STANDARD.encode([0,255,n as u8,128])})
                    } else { json!({"text":"ack"}) };
                    let frame = json!({"candidates":[{"content":{"role":"model","parts":[answer]},"finishReason":"STOP"}]});
                    if uri.path().contains("streamGenerateContent") {
                        ([("Content-Type","text/event-stream")],format!("data: {frame}\n\n")).into_response()
                    } else { Json(frame).into_response() }
                }
            }));
            Self {
                root,
                calls,
                first,
                resume,
                handler: tokio::spawn(async move { axum::serve(socket, app).await.unwrap() }),
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn config(&self, modes: &[&str], tts: bool) -> ServerConfig {
            let raw = include_str!("../../../../../../config/server.example.toml")
                .replace("type = \"openai\"", "type = \"gemini\"")
                .replace("api_family = \"chat_completions\"", "")
                .replace("http://127.0.0.1:1234/v1", &format!("{}/v1beta", self.root))
                .replace("qwen2.5-7b-instruct", "gemini-3-flash-preview")
                .replace(
                    r#"["text", "text_stream", "text_tools"]"#,
                    &serde_json::to_string(modes).unwrap(),
                );
            let path = self.dir.path().join("server.toml");
            std::fs::write(&path, raw).unwrap();
            let mut config = ServerConfig::load(&path).unwrap();
            if tts {
                config.deployment.tts = Some("gpt_sovits".into())
            }
            config
        }

        fn install(&self, f: &mut Fixture, config: &ServerConfig) -> Arc<runner_voice::Speech> {
            let tts = Arc::new(runner_voice::Speech::default());
            f.conversation.persist_events.store(true, Ordering::SeqCst);
            let modules = Arc::get_mut(&mut f.modules).unwrap();
            modules.deployment =
                Arc::new(DeploymentManager::new(config, Default::default()).unwrap());
            modules.tts = tts.clone();
            tts
        }
    }

    fn check_parts(request: &Value, pcm: &[i16], transcript: Option<&str>) {
        let contents = request["contents"].as_array().unwrap();
        let mut sources = contents
            .iter()
            .filter_map(|m| m["parts"].as_array())
            .filter(|parts| parts.iter().any(|p| p.get("inlineData").is_some()));
        let parts = sources.next().unwrap();
        assert!(sources.next().is_none());
        assert_eq!(parts.len(), 1 + usize::from(transcript.is_some()));
        assert_eq!(parts[0]["inlineData"]["mimeType"], "audio/wav");
        let bytes = STANDARD
            .decode(parts[0]["inlineData"]["data"].as_str().unwrap())
            .unwrap();
        assert!(
            bytes == wave(16_000, pcm),
            "wrong clock, sample range, or WAV envelope"
        );
        assert!(parts.get(1).and_then(|v| v["text"].as_str()) == transcript);
        assert!(!request.to_string().contains("private detector words"));
    }

    #[cfg(feature = "channel-embedded")]
    #[tokio::test]
    async fn p3_02_device_capture_to_real_gemini_http_and_decoder() {
        with_linked_fixture(|mut f| async move {
            let wire=Wire::start(false).await;
            let config=wire.config(&["text","multimodal"],false);
            let speech=wire.install(&mut f,&config);
            let (request,expected,_session)=crate::grpc::voice_session::test_device_input(
                f.modules.delivery.clone(),f.modules.deployment.clone(),OWNER,41,0,f.output.clone()).await;
            assert!(request.transcript.is_empty());
            let facts=request.audio.as_ref().unwrap().facts();
            assert_eq!(facts["detector_calls"],1);
            assert_eq!(facts["sample_frames"],expected.len());
            f.channels=Arc::new(ChannelRegistry::new());
            f.channels.register(request.output.as_ref().unwrap().channel.clone()).await.unwrap();
            send(&f,request).await.unwrap();
            assert_eq!(count(&f,"chat_messages WHERE role='assistant' AND content='ack'").await,1);
            assert_eq!(count(&f,"chat_messages WHERE role='user' AND content='' AND has_media AND audio_facts->>'detector_calls'='1'").await,1);
            assert_eq!(count(&f,"conversation_turn_accounting WHERE history_committed AND detector_calls=1 AND direct_audio_inputs=1 AND independent_stt_calls=0 AND tts_calls=0 AND native_audio_replies=0").await,1);
            let calls=wire.calls.lock().unwrap();
            assert_eq!(calls.len(),1);
            assert!(calls[0].0.ends_with("gemini-3-flash-preview:generateContent"));
            check_parts(&calls[0].1,&expected,None);
            assert!(f.output.texts.lock().unwrap().as_slice()==["ack"]);
            assert!(f.output.audio.lock().unwrap().is_empty());
            assert_eq!(speech.calls(),0);
            println!("P3-02 device_frames={} sample_mismatch=0 detector=1 model=1 independent_stt=0 tts=0",expected.len());
        }).await;
    }

    #[tokio::test]
    async fn p3_02_direct_wav_explicit_synthesis_and_mode_rejection() {
        for (tts, authorized) in [(false, false), (true, true)] {
            with_linked_fixture(move |mut f| async move {
                let wire=Wire::start(false).await;
                let mut modes=vec!["text","multimodal"];
                if authorized { modes.push("device_audio_transcript"); }
                let config=wire.config(&modes,tts);
                let speech=wire.install(&mut f,&config);
                let words=if authorized {"approved"}else{"private detector words"};
                let request=direct(&f,words);
                assert_eq!(request.audio.as_ref().unwrap().facts()["detector_calls"],0);
                send(&f,request).await.unwrap();
                assert_eq!(speech.calls(),usize::from(tts));
                assert_eq!(f.output.audio.lock().unwrap().len(),usize::from(tts));
                assert!(f.output.audio.lock().unwrap().iter().all(|p|p.source==AudioSource::Tts));
                assert!(f.output.texts.lock().unwrap().as_slice()==["ack"]);
                assert_eq!(count(&f,&format!("conversation_turn_accounting WHERE history_committed AND native_audio_replies=0 AND detector_calls=0 AND direct_audio_inputs=1 AND independent_stt_calls=0 AND tts_calls={}",usize::from(tts))).await,1);
                let events=f.conversation.events.lock().unwrap();
                assert_eq!(events.iter().filter(|e|e.event_type=="tts_call").count(),usize::from(tts));
                let plan=&events.iter().find(|e|e.event_type=="speech_plan").unwrap().payload;
                assert_eq!(plan["independent_stt_calls"],0);
                assert_eq!(plan["direct_audio_inputs"],1);
                drop(events);
                let calls=wire.calls.lock().unwrap();
                assert_eq!(calls.len(),1);
                check_parts(&calls[0].1,SOURCE,authorized.then_some(words));
                drop(calls);
                for family in ["carbon","neon","hydrogen","helium"] {
                    for denied in ["native_audio","native_audio_with_caption","device_audio_transcript"] {
                        let mut bad=config.deployment.clone();
                        let profile=bad.profiles.get_mut("chat").unwrap();
                        profile.model=format!("gemini-4-{family}");
                        profile.combinations=vec!["text".into(),denied.into()];
                        assert!(bad.validate().is_err());
                    }
                }
                let missing=wire.config(&["text"],false);
                wire.install(&mut f,&missing);
                assert!(send(&f,direct(&f,"unapproved")).await.is_err());
                assert_eq!(wire.calls.lock().unwrap().len(),1);
            }).await;
        }
    }

    #[cfg(feature = "harness-rig")]
    #[tokio::test]
    async fn p3_05_device_two_tools_preserve_signature_and_publication_binding() {
        memory_search::with_search_fixture(|mut f, _| async move {
            let wire = Wire::start(true).await;
            let config = wire.config(&["text", "multimodal", "multimodal_tools"], false);
            let tts = wire.install(&mut f, &config);
            f.policy.tools.max_tool_call_depth = 2;
            let request = direct(&f, "private detector words");
            let replacement = async {
                wire.first.notified().await;
                let mut candidate = config.deployment.clone();
                candidate.version += 1;
                candidate.profiles.get_mut("chat").unwrap().model = "other-model".into();
                f.modules.deployment.publish(1, candidate).unwrap();
                wire.resume.notify_one();
            };
            let (result, ()) = tokio::join!(send(&f, request), replacement);
            result.unwrap();
            assert_eq!(f.modules.deployment.snapshot().unwrap().version, 2);
            assert_eq!(
                count(&f, "execution_effects WHERE status='succeeded'").await,
                2
            );
            assert_eq!(count(&f, "execution_effects").await, 2);
            assert_eq!(
                count(&f, "chat_messages WHERE role='assistant' AND content='ack'").await,
                1
            );
            assert_eq!(tts.calls(), 0);
            let calls = wire.calls.lock().unwrap();
            assert_eq!(calls.len(), 3);
            for (n, (uri, body)) in calls.iter().enumerate() {
                assert!(uri.contains("gemini-3-flash-preview"));
                check_parts(body, SOURCE, None);
                let parts = body["contents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|m| m["parts"].as_array().unwrap())
                    .collect::<Vec<_>>();
                let asks = parts
                    .iter()
                    .filter(|p| p.get("functionCall").is_some())
                    .collect::<Vec<_>>();
                let answers = parts
                    .iter()
                    .filter(|p| p.get("functionResponse").is_some())
                    .collect::<Vec<_>>();
                assert_eq!((asks.len(), answers.len()), (n, n));
                for i in 0..n {
                    assert!(
                        asks[i]["thoughtSignature"]
                            == STANDARD.encode([0, 255, (i + 1) as u8, 128])
                    );
                    assert_eq!(
                        asks[i]["functionCall"]["id"],
                        answers[i]["functionResponse"]["id"]
                    );
                }
            }
        })
        .await;
    }
}

// Independent of the Gemini codec. A Start owns a bounded WAV buffer and
// End is the only positive terminal. A duplicate End is acknowledgement-only.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    Complete,
    Empty,
    Truncated,
    MissingCaption,
    Tools,
    Broken,
    Revoke,
    Hold,
}

#[derive(Default)]
struct Probe {
    calls: AtomicUsize,
    budgets: Mutex<Vec<ResponseAudioBudget>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    duplicate_ends: AtomicUsize,
    signature: Mutex<Option<Arc<rig_core::message::Message>>>,
}
impl Probe {
    fn install(self: &Arc<Self>, f: &mut Fixture, case: Case) -> Arc<runner_voice::Speech> {
        let probe = self.clone();
        let tools = matches!(case, Case::Tools | Case::Broken | Case::Revoke);
        let mode = if case == Case::MissingCaption {
            SpeechOutput::NativeWithCaption
        } else {
            SpeechOutput::Native
        };
        let model = LlmService::test_text("host-audio", |_| async {
            panic!("native output went through text")
        })
        .with_speech_test(
            (
                mode,
                Arc::new(move |request| {
                    let probe = probe.clone();
                    Box::pin(async move { probe.decode(case, request).await })
                }),
            ),
            tools,
        );
        f.conversation.persist_events.store(true, Ordering::SeqCst);
        let modules = Arc::get_mut(&mut f.modules).unwrap();
        modules.deployment = injected(Arc::new(model));
        if tools {
            modules.runner = Arc::new(Reverse {
                broken: case == Case::Broken,
                revoke: (case == Case::Revoke).then(|| f.conversation.db.clone().unwrap()),
            });
        }
        let speech = Arc::new(runner_voice::Speech::default());
        modules.tts = speech.clone();
        speech
    }

    async fn decode(
        &self,
        case: Case,
        request: crate::agent_runner::ModelTurnRequest,
    ) -> anyhow::Result<ModelTurnResponse> {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        let parts = crate::media::current_parts().unwrap();
        assert!(
            matches!(&*parts,[crate::media::NativePart::Audio{data,..}] if *data==STANDARD.encode(wave(16_000,SOURCE)))
        );
        assert!(
            request
                .messages
                .iter()
                .any(|m| matches!(m,RunnerMessage::User(t) if t.is_empty()))
        );
        let candidate = matches!(case, Case::Tools | Case::Broken | Case::Revoke) && index == 0;
        let id = Uuid::new_v4();
        let budget = ResponseAudioBudget::for_standalone_request(id)?;
        self.budgets.lock().unwrap().push(budget.clone());
        let samples = if candidate {
            &[1599i16; 160][..]
        } else {
            FINAL
        };
        let bytes = wave(16_000, samples);
        let mut audio = None;
        if case != Case::Empty {
            let reservation = budget.reserve(bytes.len()).await?;
            let mut decoded = Vec::with_capacity(bytes.len());
            for (i, chunk) in bytes.chunks(13).enumerate() {
                decoded.extend_from_slice(chunk);
                if case == Case::Truncated && i == 1 {
                    anyhow::bail!("audio stream ended before End");
                }
                if case == Case::Hold && i == 1 {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
            }
            let finished = NativeReply {
                id,
                audio: reservation.seal(decoded)?,
                frames: samples.len(),
            };
            for end_id in [id, id] {
                match &audio {
                    Some(NativeReply { id: prior, .. }) if prior == &end_id => {
                        self.duplicate_ends.fetch_add(1, Ordering::SeqCst);
                    }
                    None => audio = Some(finished.clone()),
                    _ => anyhow::bail!("terminal changed identity"),
                }
            }
        }
        let mut response = ModelTurnResponse {
            text: String::new(),
            audio,
            tool_calls: Vec::new(),
            continuity: None,
        };
        if candidate {
            assert!(request.tools.iter().any(|t| t.name == "memory_search"));
            let signature = ModelTurnContinuity::new(rig_core::message::Message::assistant(
                Uuid::new_v4().to_string(),
            ));
            *self.signature.lock().unwrap() = Some(signature.native.clone());
            response.continuity = Some(signature);
            response.tool_calls = ["alpha", "beta"]
                .into_iter()
                .map(|id| ToolCall {
                    call_id: id.into(),
                    tool_name: "memory_search".into(),
                    arguments: json!({"query":id,"max_results":1,"layers":["core"]}),
                })
                .collect();
        } else if index > 0 {
            assert_eq!(index, 1);
            let tail = &request.messages[request.messages.len() - 2..];
            let [
                RunnerMessage::Assistant {
                    continuity: Some(original),
                    ..
                },
                RunnerMessage::ToolResults(receipts),
            ] = tail
            else {
                panic!("protocol history lost")
            };
            assert!(Arc::ptr_eq(
                self.signature.lock().unwrap().as_ref().unwrap(),
                &original.native
            ));
            assert_eq!(
                receipts
                    .iter()
                    .map(|r| r.result().call_id.as_str())
                    .collect::<Vec<_>>(),
                ["alpha", "beta"]
            );
            assert!(receipts.iter().all(|r| r.result().success));
            assert_eq!(
                self.budgets.lock().unwrap()[0].reserved_bytes(),
                0,
                "candidate retained"
            );
        }
        Ok(response)
    }
    fn released(&self) {
        assert!(
            self.budgets
                .lock()
                .unwrap()
                .iter()
                .all(|b| b.reserved_bytes() == 0)
        );
    }
}

struct Reverse {
    broken: bool,
    revoke: Option<sea_orm::DatabaseConnection>,
}
impl ModuleLifecycle for Reverse {
    fn name(&self) -> &'static str {
        "test-voice-reverse"
    }
}
#[async_trait]
impl crate::agent_runner::AgentRunner for Reverse {
    async fn run(
        &self,
        input: crate::agent_runner::RunnerInput,
        host: &mut crate::agent_runner::InteractionTurnHost<'_>,
    ) -> anyhow::Result<String> {
        use crate::agent_runner::ModelTurnRequest;
        let mut messages = RunnerMessage::from_chat_messages(&input.messages)?;
        let step = host
            .call_model(ModelTurnRequest {
                messages: messages.clone(),
                tools: input.tools.clone(),
                tool_choice: None,
            })
            .await?
            .unwrap();
        assert!(step.response.audio.is_none());
        assert_eq!(step.calls.len(), 2);
        let mut receipts = Vec::new();
        for call in step.calls {
            receipts.push(host.execute_tool_call(call).await?.unwrap());
        }
        receipts.reverse();
        if let Some(db) = &self.revoke {
            db.execute_unprepared("UPDATE memory_privacy_state SET privacy_epoch=42")
                .await?;
        }
        if self.broken {
            receipts[0].result.call_id = "invalid".into();
        }
        messages.push(RunnerMessage::Assistant {
            text: step.response.text,
            tool_calls: step.response.tool_calls,
            continuity: step.response.continuity,
        });
        messages.push(RunnerMessage::ToolResults(receipts));
        let final_step = host
            .call_model(ModelTurnRequest {
                messages,
                tools: input.tools,
                tool_choice: None,
            })
            .await?
            .ok_or_else(|| anyhow::anyhow!("turn closed after dispatch"))?;
        Ok(final_step.response.text)
    }
}

async fn verify_audio_only(f: &Fixture, probe: &Probe) {
    assert_eq!(count(f,"delivery_responses WHERE status='committed' AND NOT(final_content ? 'text') AND final_content->'audio'->>'source'='native'").await,1);
    assert_eq!(count(f, "chat_messages").await, 2);
    assert_eq!(count(f,"chat_messages WHERE content='' AND has_media AND jsonb_array_length(parts)=1 AND parts->0->>'type'='audio' AND parts->0->>'available'='false'").await,2);
    assert_eq!(count(f,"deliveries WHERE media_kind='audio' AND offered_frames=9 AND accepted_frames=9 AND submitted_frames=9 AND presented_frames IS NULL AND content->>'source'='native'").await,1);
    assert_eq!(count(f,"conversation_turn_accounting WHERE history_committed AND native_audio_replies=1 AND detector_calls=0 AND direct_audio_inputs=1 AND independent_stt_calls=0 AND tts_calls=0").await,1);
    assert_eq!(count(f, "memory_items").await, 0);
    assert_eq!(count(f, "web_media").await, 0);
    assert!(f.output.texts.lock().unwrap().is_empty());
    let mut played = f.output.audio.lock().unwrap();
    assert_eq!(played.len(), 1);
    let payload = played.pop().unwrap();
    assert_eq!(payload.source, AudioSource::Native);
    assert!(payload.data.as_ref() == wave(16_000, FINAL));
    drop(payload);
    let events = f.conversation.events.lock().unwrap();
    assert!(
        events
            .iter()
            .all(|e| !matches!(e.event_type.as_str(), "cache_write_scheduled" | "tts_call"))
    );
    assert!(events.iter().any(|e| e.event_type == "memory_capture"
        && e.payload["text_skipped"]["reason"] == "no_reliable_text"));
    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        probe.duplicate_ends.load(Ordering::SeqCst)
    );
    probe.released();
}

#[tokio::test]
async fn p3_03_host_rejects_a_second_audio_terminal_even_if_the_adapter_repeats_it() {
    use super::super::speech::{SpeechPlan, accept_reply};
    let mut turn = VoiceTurn::request(CancellationToken::new());
    turn.speech = Some(Arc::new(SpeechPlan {
        input_facts: None,
        output: SpeechOutput::Native,
    }));
    let id = Uuid::new_v4();
    let budget = ResponseAudioBudget::for_standalone_request(id).unwrap();
    let data = wave(16_000, FINAL);
    for first in [true, false] {
        let mut terminal = ModelTurnResponse {
            text: String::new(),
            audio: Some(NativeReply {
                id,
                audio: budget.copy_from_slice(&data).await.unwrap(),
                frames: FINAL.len(),
            }),
            tool_calls: vec![],
            continuity: None,
        };
        assert_eq!(accept_reply(&turn, &mut terminal).is_ok(), first);
        assert!(terminal.audio.is_none());
        assert_eq!(turn.native_reply.get().unwrap().id, id);
        assert_eq!(budget.reserved_bytes(), data.len());
    }
    drop(turn);
    assert_eq!(budget.reserved_bytes(), 0);
}

#[tokio::test]
async fn p3_03_audio_only_duplicate_empty_truncated_and_required_caption() {
    for case in [
        Case::Complete,
        Case::Empty,
        Case::Truncated,
        Case::MissingCaption,
    ] {
        with_linked_fixture(move |mut f| async move {
            let probe = Arc::new(Probe::default());
            let tts = probe.install(&mut f, case);
            let result = send(&f, direct(&f, "")).await;
            assert_eq!(tts.calls(), 0);
            assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
            if case == Case::Complete {
                result.unwrap();
                verify_audio_only(&f, &probe).await;
            } else {
                assert!(result.is_err());
                assert_eq!(count(&f, "chat_messages WHERE role='assistant'").await, 0);
                assert_eq!(count(&f, "delivery_responses").await, 0);
                assert!(f.output.audio.lock().unwrap().is_empty());
                probe.released();
            }
        })
        .await;
    }
}

#[tokio::test]
async fn p3_05_candidate_discard_reverse_receipts_and_reject_changed_id() {
    for case in [Case::Tools, Case::Broken, Case::Revoke] {
        memory_search::with_search_fixture(move |mut f, _| async move {
            let probe = Arc::new(Probe::default());
            let tts = probe.install(&mut f, case);
            let result = send(&f, direct(&f, "")).await;
            assert_eq!(tts.calls(), 0);
            assert_eq!(
                count(&f, "execution_effects WHERE status='succeeded'").await,
                2
            );
            assert_eq!(count(&f, "execution_effects").await, 2);
            if case == Case::Tools {
                result.unwrap();
                assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
                verify_audio_only(&f, &probe).await;
            } else {
                assert!(result.is_err());
                assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
                assert_eq!(count(&f, "delivery_responses").await, 0);
                assert!(f.output.audio.lock().unwrap().is_empty());
                probe.released();
            }
        })
        .await;
    }
}

#[tokio::test]
async fn p3_06_queued_replaced_output_decode_cancel_revoke_and_late_end() {
    for stage in ["queued", "replacement", "cancel", "retire", "revoke"] {
        with_linked_fixture(move |mut f| async move {
            let probe = Arc::new(Probe::default());
            let tts = probe.install(&mut f, Case::Hold);
            let request = direct(&f, "");
            let cancel = request.cancel.clone();
            let output = request.output.as_ref().unwrap().producer.output();
            match stage {
                "queued" => cancel.cancel(),
                "replacement" => {
                    f.channels = Arc::new(ChannelRegistry::new());
                    f.channels
                        .register(Arc::new(OutputChannel {
                            owner: Some(OWNER),
                            ..Default::default()
                        }))
                        .await
                        .unwrap();
                }
                _ => {}
            }
            if matches!(stage, "queued" | "replacement") {
                let result = send(&f, request).await;
                assert_eq!(result.is_err(), stage == "replacement");
                assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
            } else {
                let shutdown = async {
                    probe.entered.notified().await;
                    assert!(probe.budgets.lock().unwrap()[0].reserved_bytes() > 0);
                    match stage {
                        "cancel" => cancel.cancel(),
                        "retire" => output.retire(),
                        "revoke" => {
                            f.conversation
                                .db
                                .as_ref()
                                .unwrap()
                                .execute_unprepared(
                                    "UPDATE memory_privacy_state SET privacy_epoch=42",
                                )
                                .await
                                .unwrap();
                        }
                        _ => unreachable!(),
                    }
                    probe.release.notify_one();
                };
                let (_result, ()) = tokio::join!(send(&f, request), shutdown);
                assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
            }
            assert_eq!(count(&f, "chat_messages WHERE role='assistant'").await, 0);
            assert_eq!(count(&f, "deliveries").await, 0);
            assert_eq!(count(&f, "execution_effects").await, 0);
            assert_eq!(tts.calls(), 0);
            assert!(f.output.audio.lock().unwrap().is_empty());
            probe.released();
        })
        .await;
    }
}

#[tokio::test]
async fn p3_06_playback_invalidation_keeps_only_the_original_delivery() {
    for stage in ["cancel", "retire", "revoke"] {
        with_linked_fixture(move |mut f| async move {
            let probe = Arc::new(Probe::default());
            let tts = probe.install(&mut f, Case::Complete);
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            f.output = Arc::new(OutputChannel {
                owner: Some(OWNER),
                first_gate: Some(gate.clone()),
                playback_fixture: Some(true),
                ..Default::default()
            });
            f.channels = Arc::new(ChannelRegistry::new());
            f.channels.register(f.output.clone()).await.unwrap();
            let request = direct(&f, "");
            let cancel = request.cancel.clone();
            let output = request.output.as_ref().unwrap().producer.output();
            let invalidate = async {
                while f.output.audio.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
                match stage {
                    "cancel" => cancel.cancel(),
                    "retire" => output.retire(),
                    "revoke" => {
                        f.conversation
                            .db
                            .as_ref()
                            .unwrap()
                            .execute_unprepared("UPDATE memory_privacy_state SET privacy_epoch=42")
                            .await
                            .unwrap();
                    }
                    _ => unreachable!(),
                }
                gate.add_permits(1);
            };
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                let (_result, ()) = tokio::join!(send(&f, request), invalidate);
                assert_eq!(f.output.audio.lock().unwrap().drain(..).count(), 1);
                while probe
                    .budgets
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|b| b.reserved_bytes() != 0)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
            assert_eq!(count(&f, "deliveries").await, 1);
            assert_eq!(
                count(&f, "delivery_responses WHERE status='committed'").await,
                0
            );
            assert_eq!(count(&f, "chat_messages WHERE role='assistant'").await, 0);
            assert_eq!(tts.calls(), 0);
            probe.released();
        })
        .await;
    }
}
