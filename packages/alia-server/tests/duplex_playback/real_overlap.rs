//! File-backed speech on both ends of one paired gRPC session.
use super::*;
#[path = "../real_voice_profiles/mod.rs"]
mod real_voice_profiles;
use alia_proto::voice::{
    self, device_frame, session_event, voice_session_client::VoiceSessionClient,
};
use alia_server::{
    bootstrap::ServerBuilder,
    modules::delivery::audio::EncodedAudio,
    providers::adapter::{TtsAdapter, TtsAudioStream, TtsRequest},
};
use sea_orm::{DatabaseBackend, Statement};
use serde_json::Value;
use tokio::{process::Command, sync::mpsc};
use tokio_stream::wrappers::ReceiverStream;

fn wall_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

struct SystemVoice(PathBuf);

#[tonic::async_trait]
impl ServerLifecycle for SystemVoice {
    fn name(&self) -> &'static str {
        "macos-speech-file"
    }
}
impl SystemVoice {
    async fn wav(
        &self,
        request: &TtsRequest,
        budget: &ResponseAudioBudget,
    ) -> anyhow::Result<Vec<u8>> {
        let start_ms = wall_ms();
        let wav = self.0.join(format!("{}.wav", Uuid::new_v4()));
        let aiff = wav.with_extension("aiff");
        anyhow::ensure!(
            Command::new("/usr/bin/say")
                .args(["-v", "Tingting", "-r", "260", "-o"])
                .arg(&aiff)
                .arg("--")
                .arg(&request.text)
                .kill_on_drop(true)
                .status()
                .await?
                .success(),
            "say failed"
        );
        anyhow::ensure!(
            Command::new("/opt/homebrew/bin/ffmpeg")
                .args(["-nostdin", "-loglevel", "error", "-i"])
                .arg(aiff)
                .args(["-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
                .arg(&wav)
                .kill_on_drop(true)
                .status()
                .await?
                .success(),
            "audio conversion failed"
        );
        let bytes = tokio::fs::read(&wav).await?;
        println!(
            "SYNTH {}",
            json!({"start_unix_ms":start_ms,"end_unix_ms":wall_ms(),"text":request.text,"budget_owner":format!("{:?}",budget.owner()),"wav":wav.file_name().unwrap().to_str(),"bytes":bytes.len()})
        );
        Ok(bytes)
    }
}

#[tonic::async_trait]
impl TtsAdapter for SystemVoice {
    async fn synthesize_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        budget
            .copy_from_slice(&self.wav(request, &budget).await?)
            .await
    }
    async fn synthesize_stream_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        let bytes = self.wav(request, &budget).await?;
        Ok(Box::pin(async_stream::try_stream! {
            for chunk in bytes.chunks(64 * 1024) {
                yield budget.copy_from_slice(chunk).await?;
            }
        }))
    }
}

fn token() -> String {
    let key = ed25519_dalek::SigningKey::from_bytes(&[19; 32]);
    let subject = alia_transport::embedded_device_auth_subject(
        "companion-paired-device",
        key.verifying_key().as_bytes(),
    );
    alia_transport::mint_auth_token(
        &key,
        &subject,
        alia_transport::EMBEDDED_INGRESS_SCOPE,
        Duration::from_secs(60),
    )
    .unwrap()
}

fn callback(device: &Device) -> Option<PlaybackProgress> {
    let mut state = device.state.lock().unwrap();
    let mut queued = device.queued.lock().unwrap();
    let id = queued.iter().find(|(_, p)| !p.is_empty())?.0;
    let submission = device.submissions.lock().unwrap().get(&id).unwrap().clone();
    let write = submission.begin_output()?;
    let frames = queued
        .iter()
        .take_while(|(i, _)| *i == id)
        .take_while(|(_, p)| !p.is_empty())
        .map(|(_, p)| p.len())
        .sum::<usize>()
        .min(1600);
    assert!(frames > 0);
    let mut remaining = frames;
    while remaining > 0 {
        let count = remaining.min(queued[0].1.len());
        queued[0].1.drain(..count);
        if queued[0].1.is_empty() {
            queued.remove(0);
        }
        remaining -= count;
    }
    state.1.drain(..frames);
    write.finish(frames as u64);
    device.changed.notify_all();
    Some(submission.snapshot(0))
}

async fn rows(s: &Scene, sql: &str) -> Vec<Value> {
    s.f.db
        .query_all(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.try_get("", "doc").unwrap())
        .collect()
}

async fn results(s: &Scene) -> Vec<Value> {
    rows(s,"SELECT jsonb_build_object('request',r.request_id,'response',r.response_id,'status',r.status,'content',r.content,'final',r.final_content,'plays',(SELECT jsonb_agg(jsonb_build_object('playback',d.playback_id,'status',d.status,'offered',d.offered_frames,'submitted',d.submitted_frames) ORDER BY d.created_at) FROM deliveries d WHERE d.response_id=r.response_id),'events',(SELECT jsonb_object_agg(event_type,payload ORDER BY sequence) FROM conversation_events WHERE turn_id=r.request_id AND event_type IN ('route_decision','route_execution','llm_result','turn_completed'))) AS doc FROM delivery_responses r ORDER BY created_at").await
}

async fn conversation(
    s: &mut Scene,
    endpoint: String,
    directory: &std::path::Path,
    events: &EventBus,
) {
    let mut chunks = events.subscribe();
    let wait_for_text = std::env::var_os("ALIA_OVERLAP_AFTER_TEXT").is_some();
    let mut first_text_at = None;
    let phase = std::env::var("ALIA_OVERLAP_PHASE").unwrap_or_else(|_| "playback".into());
    let names: &[&str] = match phase.as_str() {
        "playback" => &["original", "agree", "correct", "add"],
        "agree" => &["original", "agree"],
        "correct" => &["original", "correct"],
        "add" => &["original", "add"],
        other => panic!("unknown overlap phase {other}"),
    };
    let clips: Vec<_> = names
        .iter()
        .map(|name| std::fs::read(directory.join(format!("{name}.pcm"))).unwrap())
        .collect();
    let boot = Uuid::new_v4();
    let (tx, rx) = mpsc::channel(12);
    tx.send(voice::DeviceFrame {
        payload: Some(device_frame::Payload::Open(voice::OpenSession {
            protocol_version: VOICE_CONTRACT_VERSION,
            software_hold: true,
            max_hold_ms: MAX_HOLD_MS,
            dialogue_tasks: true,
            device_boot_id: boot.to_string(),
            channel_id: "test-device".into(),
            ..Default::default()
        })),
    })
    .await
    .unwrap();
    let mut req = Request::new(ReceiverStream::new(rx));
    req.metadata_mut().insert(
        "authorization",
        format!("Bearer {}", token()).parse().unwrap(),
    );
    req.metadata_mut()
        .insert("x-alia-channel-id", "test-device".parse().unwrap());
    let mut client = VoiceSessionClient::connect(endpoint).await.unwrap();
    let mut stream = client.stream(req).await.unwrap().into_inner();
    let ready = stream.message().await.unwrap().unwrap();
    assert!(matches!(ready.payload,Some(session_event::Payload::Ready(ref v)) if v.dialogue_tasks));
    s.scope = VoiceScope {
        session_id: ready.session_id.parse().unwrap(),
        device_boot_id: boot,
        generation_epoch: ready.generation_epoch,
    };
    s.capture = CaptureControlBarrier::default();
    s.session
        .activate_with_capture(&s.scope, s.capture.clone(), MAX_HOLD_MS)
        .unwrap();
    println!(
        "READY {}",
        json!({"session":ready.session_id,"boot":boot,"epoch":ready.generation_epoch})
    );
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut next_clip = 0usize;
    let mut last_speech = false;
    let mut active = None;
    let mut sequence = 0u64;
    let mut received = 0usize;
    let mut first_task = String::new();
    let mut pending_task = String::new();
    let mut revised_request = None;
    let mut epochs = Vec::new();
    let mut play_epochs = Vec::new();
    let mut todo = Vec::new();
    let mut settled = 0;
    let started = std::time::Instant::now();
    println!(
        "CLOCK {}",
        json!({"unix_ms":wall_ms(),"session":ready.session_id})
    );
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(190),
            "session deadline: clips={next_clip} evidence={received} playback={play_epochs:?}"
        );
        tokio::select! {
            message = stream.message() => {
                let e = message.unwrap().expect("stream closed");
                assert_eq!(e.session_id, ready.session_id);
                if e.generation_epoch > s.scope.generation_epoch {
                    s.scope.generation_epoch = e.generation_epoch;
                    s.session.fence(&s.scope, false).unwrap();
                }
                match e.payload.unwrap() {
                    session_event::Payload::Evidence(v) => {
                        println!(
                            "TRANSCRIPT {}",
                            json!({"ms":started.elapsed().as_millis(),"clip":names[next_clip-1],"detection":v.request_id,"epoch":e.generation_epoch,"sequence":v.through_sequence,"inference_ms":v.inference_ms,"text":v.transcript,"state":v.state,"decision":v.output_decision,"enqueued":v.response_enqueued,"tasks":v.accepted_task_ids,"clarification":v.clarification})
                        );
                        if v.state == voice::TurnState::Incomplete as i32 {
                            continue;
                        }
                        assert_eq!(next_clip, received + 1);
                        match names[received] {
                            "original" => {
                                assert_eq!(v.accepted_task_ids.len(), 1);
                                first_task = v.accepted_task_ids[0].clone();
                                epochs.push(e.generation_epoch);
                            }
                            "agree" => {
                                assert_eq!(v.transcript.trim_matches(['。', ' ']), "嗯嗯");
                                assert!(v.accepted_task_ids.is_empty() && !v.response_enqueued);
                                assert_eq!(e.generation_epoch, epochs[0]);
                                assert_eq!(s.wire.controls.lock().unwrap().len(), 0);
                            }
                            "correct" => {
                                assert!(active.is_none() && v.transcript.contains("周六"), "premature or incomplete revision: {}", v.transcript);
                                assert_eq!(v.accepted_task_ids, [first_task.as_str()]);
                                assert!(e.generation_epoch > epochs[0]);
                                epochs.push(e.generation_epoch);
                            }
                            "add" => {
                                assert_eq!(v.accepted_task_ids.len(), 1);
                                pending_task = v.accepted_task_ids[0].clone();
                                assert_ne!(pending_task, first_task);
                                assert_eq!(Some(&e.generation_epoch), epochs.last());
                                assert!(!v.response_enqueued);
                            }
                            _ => panic!("extra semantic result"),
                        }
                        received += 1;
                    }
                    session_event::Payload::TaskAdmitted(v) => {
                        println!(
                            "ADMITTED {}",
                            json!({"task":v.task_id,"revision":v.revision,"epoch":e.generation_epoch,"ms":started.elapsed().as_millis()})
                        );
                        assert_eq!(v.task_id, pending_task);
                        assert_eq!(v.revision, 1);
                        assert!(epochs.len() == 2 || phase == "add");
                        epochs.push(e.generation_epoch);
                    }
                    other => panic!("unexpected voice event {other:?}"),
                }
            }
            _ = tick.tick() => {
                let output = callback(&s.device);
                if let Some(p) = &output {
                    let epoch = p.identity.scope.generation_epoch;
                    if play_epochs.last() != Some(&epoch) {
                        play_epochs.push(epoch);
                    }
                    println!(
                        "PLAY {}",
                        json!({"ms":started.elapsed().as_millis(),"tick":sequence,"epoch":epoch,"playback":p.identity.playback_id,"submitted":p.submitted_source_frames,"accepted":p.accepted_source_frames,"end":p.observation_end})
                    );
                }
                while let Ok(event) = chunks.try_recv() {
                    if let alia_server::event::ServerEvent::StreamChunk {
                        channel_id, chunk, ..
                    } = event
                    {
                        if first_text_at.is_none() && channel_id == "test-device" && !chunk.trim().is_empty() {
                            first_text_at = Some(wall_ms());
                            println!(
                                "FIRST_VISIBLE_TEXT {}",
                                json!({"wall_ms":first_text_at,"text":chunk})
                            );
                        }
                    }
                }
                let generation_call = if (!wait_for_text || first_text_at.is_some())
                    && phase != "playback"
                    && next_clip == 1
                    && received == 1
                    && play_epochs.is_empty()
                {
                    rows(s, "SELECT jsonb_build_object('request',e.turn_id,'role',e.payload->'route','call_unix_ms',extract(epoch from e.created_at)*1000) AS doc FROM conversation_events e JOIN voice_todos t ON t.attempt=e.turn_id WHERE e.event_type='llm_call' AND clock_timestamp() >= e.created_at + interval '250 milliseconds' AND NOT EXISTS(SELECT 1 FROM conversation_events done WHERE done.turn_id=e.turn_id AND done.event_type='llm_result' AND done.sequence>e.sequence) ORDER BY e.sequence DESC LIMIT 1").await.pop()
                } else {
                    None
                };
                assert!(
                    !(wait_for_text && phase != "playback" && next_clip == 1 && !play_epochs.is_empty()),
                    "first playback arrived before eligible generated text; unqualified run"
                );
                let can_start = next_clip == 0
                    || generation_call.is_some()
                    || (phase == "playback"
                        && received == next_clip
                        && output.as_ref().is_some_and(|p| {
                            let index = usize::from(next_clip == 3);
                            epochs.get(index) == Some(&p.identity.scope.generation_epoch)
                                && p.submitted_source_frames.unwrap_or(0) > 1600
                                && p.observation_end.is_none()
                        }));
                if active.is_none() && next_clip < names.len() && can_start {
                    println!(
                        "ONSET {}",
                        json!({"clip":names[next_clip],"ms":started.elapsed().as_millis(),"tick":sequence,"playing":output,"generation":generation_call,"first_text_seen_ms":first_text_at,"wall_ms":wall_ms()})
                    );
                    active = Some((next_clip, 0usize));
                    next_clip += 1;
                }
                let clip_index = active.map(|(index, _)| index);
                let mut frame = vec![0; 3200];
                if let Some((index, pos)) = active {
                    let end = clips[index].len().min(pos + 3200);
                    frame[..end - pos].copy_from_slice(&clips[index][pos..end]);
                    if end == clips[index].len() {
                        println!(
                            "LAST_INPUT {}",
                            json!({"clip":names[index],"ms":started.elapsed().as_millis(),"tick":sequence,"frame_bytes":end-pos})
                        );
                    }
                    active = (end < clips[index].len()).then_some((index, end));
                }
                // A two-second gap in the file must reach the server as silence.
                let speech = clip_index.is_some() && frame.iter().any(|byte| *byte != 0);
                if speech != last_speech {
                    println!("VAD {}", json!({"ms":started.elapsed().as_millis(),"tick":sequence,"speech":speech,"clip":names[next_clip-1]}));
                    last_speech = speech;
                }
                if sequence % 300 == 299 {
                    tx.send(voice::DeviceFrame {
                        payload: Some(device_frame::Payload::RefreshAuth(voice::RefreshAuth {
                            bearer_token: token(),
                        })),
                    })
                    .await
                    .unwrap();
                }
                s.session
                    .accept_capture(&s.capture, sequence, speech, || Ok(()))
                    .unwrap();
                tx.send(voice::DeviceFrame {
                    payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                        sequence,
                        sample_offset: sequence * 1600,
                        pcm_s16le: frame,
                        speech_active: speech,
                    })),
                })
                .await
                .unwrap();
                sequence += 1;
                if sequence % 2 == 0 {
                    let current=rows(s,"SELECT jsonb_build_object('task',id,'revision',revision,'request',attempt,'body',body) AS doc FROM voice_todos ORDER BY id").await;
                    if current.is_empty() && !todo.is_empty() && play_epochs.is_empty() && phase == "playback" {
                        panic!("first answer released without any software playback");
                    }
                    if let Some(req) = current.iter().find(|r| r["revision"] == 2).and_then(|r| r["request"].as_str()) {
                        revised_request = Some(req.to_owned());
                    }
                    if current != todo {
                        println!(
                            "TODO {}",
                            json!({"ms":started.elapsed().as_millis(),"tasks":current})
                        );
                        todo = current;
                    }
                    let expected =
                        1 + usize::from(names.contains(&"correct")) + usize::from(names.contains(&"add"));
                    if received == names.len()
                        && epochs.len() == expected
                        && play_epochs.last() == epochs.last()
                        && todo.is_empty()
                    {
                        settled += 1;
                        if settled >= 5 {
                            break;
                        }
                    }
                }
            }
        }
    }
    let answers = results(s).await;
    if names.contains(&"correct") {
        let req = revised_request.expect("revision 2 has no observed request");
        let answer = answers.iter().find(|r| r["request"] == req).unwrap()["final"]["text"].as_str().unwrap();
        let saturday = answer.find("周六").or_else(|| answer.find("星期六")).or_else(|| answer.find("礼拜六")).expect("answer omitted the corrected day");
        assert!(!["周五","星期五","礼拜五"].iter().any(|day| answer[..saturday].contains(day)), "answer opened with superseded conditions: {answer}");
        assert!(["分组","小组"].iter().any(|s| answer.contains(s)) && ["演讲","分享"].iter().any(|s| answer.contains(s)), "requested comparison missing: {answer}");
    }
    let cancelled_before_registration = phase == "correct" && answers.len() == 1;
    assert_eq!(
        answers.len() + usize::from(cancelled_before_registration),
        epochs.len()
    );
    for a in &answers {
        if a["status"] == "interrupted" || a["status"] == "discarded" {
            continue;
        }
        let e = &a["events"];
        let routing = &e["route_decision"]["routing"];
        assert_eq!(routing["backend"], "openai_decisions_magpie");
        assert!(routing["provider_request_id"].is_string() && routing["fallback_reason"].is_null());
        assert!(a["final"]["text"].as_str().is_some_and(|v| !v.is_empty()));
        assert_eq!(e["turn_completed"]["response_was_fallback"], false);
    }
    if phase == "correct" {
        assert_eq!(play_epochs, epochs[1..]);
    } else {
        assert_eq!(play_epochs, epochs);
    }
    for submission in s.device.submissions.lock().unwrap().values() {
        println!("FINAL_PLAY {}", json!(submission.snapshot(0)));
    }
    tx.send(voice::DeviceFrame {
        payload: Some(device_frame::Payload::Close(voice::CloseSession {})),
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real file speech, Easy-Turn, paid Magpie routes and answers, isolated PostgreSQL"]
async fn real_models_and_overlapping_playback() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("alia_voice_timing=debug")
        .with_ansi(false)
        .try_init();
    delivery_support::with_db_timeout(Duration::from_secs(230), |fixture| async move {
        let directory = PathBuf::from(std::env::var_os("ALIA_DECISION_PCM_DIR").unwrap());
        let profiles: Value = serde_json::from_slice(
            &std::fs::read(std::env::var_os("ALIA_REVIEWED_ANSWER_PROFILES").unwrap()).unwrap(),
        )
        .unwrap();
        let mut paired = None;
        Runtime::initialize(&mut paired, fixture, 8192).await;
        let paired = paired.unwrap();
        let mut s = paired.scene.clone();
        s.service.shutdown().await.unwrap();
        let mut config = real_voice_profiles::config(&paired._directory.0, &profiles);
        // The sequential profile buffers full replies. Exercise the normal voice
        // streaming policy here, with an explicit switch for comparison runs.
        config.policies.conversation.streaming_enabled =
            std::env::var("ALIA_SENTENCE_STREAM").as_deref() != Ok("0");
        config.server.id = "server".into();
        let stop = CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let runtime = ServerBuilder::new(
            Arc::new(config),
            s.f.db.clone(),
            EventBus::new(64),
            stop.clone(),
        )
        .with_tts(SystemVoice(paired._directory.0.clone()))
        .build()
        .await
        .unwrap();
        let state = runtime.state().clone();
        state.channels.register(s.channel.clone()).await.unwrap();
        s.channel.binding_client().await.unwrap();
        let endpoint = format!("http://{}", runtime.grpc_addr().unwrap());
        let server = tokio::spawn(runtime.run());
        let outcome = AssertUnwindSafe(conversation(&mut s, endpoint, &directory,&state.event_bus))
            .catch_unwind()
            .await;
        let stages=rows(&s,"SELECT jsonb_build_object('request',turn_id,'event',event_type,'seq',sequence,'wall_ms',floor(extract(epoch from created_at)*1000),'role',payload->'route','model_response_id',payload->'provider_response_id','mode',payload->'mode') AS doc FROM conversation_events ORDER BY created_at,sequence").await;
        println!("STAGES {}", json!(stages));
        println!("RESULTS {}", json!(results(&s).await));
        println!("CONTROLS {}", json!(*s.wire.controls.lock().unwrap()));
        s.session.revoke_all().unwrap();
        stop.cancel();
        let joined = tokio::time::timeout(Duration::from_secs(15), server).await;
        paired.close().await;
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
        joined.unwrap().unwrap().unwrap();
    })
    .await;
}
