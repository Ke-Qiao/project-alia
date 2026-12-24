#[path = "../real_voice_profiles/mod.rs"]
mod real_voice_profiles;
use super::*;
use alia_server::{bootstrap::ServerBuilder, event::EventBus};
use futures::FutureExt;
use serde_json::{Value, json};
use std::panic::AssertUnwindSafe;

#[tokio::test]
#[ignore = "two real paid decision and answer turns; requires isolated PG, Easy-Turn, Magpie and synthetic PCM"]
async fn one_grpc_session_two_real_answers() {
    delivery_support::with_db_timeout(Duration::from_secs(180), run).await;
}

async fn run(fixture: Fixture) {
    let clips = PathBuf::from(std::env::var_os("ALIA_DECISION_PCM_DIR").unwrap());
    let profiles: Value = serde_json::from_slice(
        &std::fs::read(std::env::var_os("ALIA_REVIEWED_ANSWER_PROFILES").unwrap()).unwrap(),
    )
    .unwrap();
    let directory = std::env::temp_dir().join(format!("alia-voice-{}", Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let config = real_voice_profiles::config(&directory, &profiles);
    let stop = CancellationToken::new();
    let _on_drop = stop.clone().drop_guard();
    let runtime = ServerBuilder::new(
        Arc::new(config),
        fixture.db.clone(),
        EventBus::new(64),
        stop.clone(),
    )
    .build()
    .await
    .unwrap();
    let state = runtime.state().clone();
    let endpoint = format!("http://{}", runtime.grpc_addr().unwrap());
    let device = Arc::new(TestChannel {
        fences: Default::default(),
        owner: fixture.user,
        db: fixture.db.clone(),
        output: Default::default(),
    });
    state.channels.register(device.clone()).await.unwrap();
    let serving = tokio::spawn(runtime.run());
    let outcome = AssertUnwindSafe(async {
        let mut client = VoiceSessionClient::connect(endpoint).await.unwrap();
        let boot = Uuid::new_v4();
        let (tx, rx) = mpsc::channel(8);
        tx.send(DeviceFrame{payload:Some(device_frame::Payload::Open(OpenSession{
            protocol_version:VOICE_CONTRACT_VERSION,software_hold:true,max_hold_ms:NEGOTIATED_HOLD_MS,
            initiative_admission:false,initiative_capture_gate_version:0,dialogue_tasks:true,device_boot_id:boot.to_string(),channel_id:CHANNEL.into(),
        }))}).await.unwrap();
        let mut request = Request::new(ReceiverStream::new(rx));
        request.metadata_mut().insert("authorization",format!("Bearer {TEST_TOKEN}").parse().unwrap());
        request.metadata_mut().insert("x-alia-channel-id", CHANNEL.parse().unwrap());
        let mut stream = client.stream(request).await.unwrap().into_inner();
        let ready = event(&mut stream).await;
        assert!(matches!(ready.payload,Some(session_event::Payload::Ready(ref value)) if value.dialogue_tasks));
        println!("READY session={} boot={boot} dialogue_tasks=true",ready.session_id);
        let (clips_tx, mut clips_rx) = mpsc::channel::<Vec<u8>>(1);
        let capture = tokio::spawn(async move {
            let mut clock = tokio::time::interval(Duration::from_millis(100));
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let (mut sequence, mut offset) = (0u64,0u64);
            let (mut audio, mut position) = (Vec::new(), 0usize);
            loop {
                clock.tick().await;
                if position == audio.len() {
                    match clips_rx.try_recv() {
                        Ok(clip) => {audio = clip; position = 0;}
                        Err(mpsc::error::TryRecvError::Disconnected) => break,
                        Err(mpsc::error::TryRecvError::Empty) => {}
                    }
                }
                let speech = position < audio.len();
                let frame = if speech {
                    let end = (position + 3200).min(audio.len());
                    let frame = audio[position..end].to_vec();
                    position = end;
                    frame
                } else { vec![0;3200] };
                let samples = frame.len() as u64 / 2;
                device.capture(sequence,speech);
                if tx.send(DeviceFrame{payload:Some(device_frame::Payload::Audio(CaptureFrame{
                    sequence,sample_offset:offset,pcm_s16le:frame,speech_active:speech,
                }))}).await.is_err() {return;}
                sequence += 1;
                offset += samples;
            }
            let _ = tx.send(DeviceFrame{payload:Some(device_frame::Payload::Close(CloseSession{}))}).await;
        });
        for role in ["minor", "major"] {
            let pcm = std::fs::read(clips.join(format!("{role}.pcm"))).unwrap();
            let duration = Duration::from_millis(pcm.len() as u64 / 32);
            clips_tx.send(pcm).await.unwrap();
            let received = tokio::time::timeout(duration+Duration::from_secs(18),stream.message()).await.expect("no turn evidence while capture was continuously online").unwrap().unwrap();
            assert_eq!(received.session_id,ready.session_id);
            let Some(session_event::Payload::Evidence(evidence)) = received.payload else {panic!("expected voice evidence")};
            println!("TRANSCRIPT role_case={role} detection={} text={:?} state={} tasks={:?}",evidence.request_id,evidence.transcript,evidence.state,evidence.accepted_task_ids);
            assert_eq!(evidence.state,TurnState::Complete as i32);
            assert_eq!(evidence.accepted_task_ids.len(),1);
            let task:Uuid = evidence.accepted_task_ids[0].parse().unwrap();
            let request_id = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(row) = fixture.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                        "SELECT attempt FROM voice_todos WHERE owner_id=$1 AND id=$2 AND attempt IS NOT NULL",[fixture.user.into(),task.into()])).await.unwrap() {
                        break row.try_get::<Uuid>("","attempt").unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.unwrap();
            println!("LINK task={task} request={request_id}");
            let row = tokio::time::timeout(Duration::from_secs(65), async {
                loop {
                    let result=fixture.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                        "SELECT r.response_id, r.final_content->>'text' AS answer, (SELECT jsonb_object_agg(event_type,payload ORDER BY sequence) FROM conversation_events WHERE turn_id=r.request_id) AS events FROM delivery_responses r WHERE r.request_id=$1 AND r.user_id=$2 AND r.final_content IS NOT NULL",
                        [request_id.into(), fixture.user.into()])).await.unwrap();
                    if let Some(row) = result {break row;}
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }).await;
            let Ok(row) = row else {
                let events=fixture.db.query_all(Statement::from_sql_and_values(DatabaseBackend::Postgres,"SELECT event_type FROM conversation_events WHERE turn_id=$1 ORDER BY sequence",[request_id.into()])).await.unwrap();
                panic!("no answer for {request_id}; events={:?}",events.iter().map(|e|e.try_get::<String>("","event_type").unwrap()).collect::<Vec<_>>());
            };
            let events:Value=row.try_get("","events").unwrap();
            let decision=&events["route_decision"]["routing"];
            let answer_model=&events["llm_result"];
            let completed=&events["turn_completed"];
            let answer:String=row.try_get("","answer").unwrap();
            let record=json!({"session_id":ready.session_id,"boot_id":boot,"detection_id":evidence.request_id,
                "voice_task_id":task,"request_id":request_id,"response_id":row.try_get::<Uuid>("","response_id").unwrap(),
                "transcript":evidence.transcript,"decision":decision,"executed_role":events["route_execution"]["route"],
                "answer_call":answer_model,"answer_token_budget":profiles[role]["max_output_tokens"],"answer":answer,
                "answer_fallback":completed["response_was_fallback"],"cache_hit":completed["cache_hit"],"used_tools":completed["used_tools"]});
            println!("TURN {record}");
            assert_eq!(decision["backend"],"openai_decisions_magpie");
            assert_eq!(decision["model"],"gpt-6-luna");
            assert!(decision["fallback_reason"].is_null() && decision["provider_request_id"].is_string());
            assert_eq!(decision["choice"],format!("{role}_llm"));
            assert_eq!(record["executed_role"],decision["choice"]);
            assert_eq!(answer_model["requested_model"],profiles[role]["model"]);
            assert!(answer_model["returned_model"].as_str().is_some_and(|name| !name.is_empty()));
            assert!(answer_model["provider_response_id"].is_string());
            assert_eq!(answer_model["response_chars"],answer.chars().count());
            assert!(!answer.is_empty());
            for key in ["answer_fallback","cache_hit","used_tools"] {assert_eq!(record[key],false);}
        }
        drop(clips_tx);
        capture.await.unwrap();
    }).catch_unwind().await;
    stop.cancel();
    let joined = tokio::time::timeout(Duration::from_secs(8), serving).await;
    std::fs::remove_dir_all(directory).unwrap();
    if let Err(failure) = outcome {
        std::panic::resume_unwind(failure);
    }
    joined.unwrap().unwrap().unwrap();
}
