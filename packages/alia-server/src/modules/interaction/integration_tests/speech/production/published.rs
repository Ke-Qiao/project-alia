//! Keep exactly the same available TTS port in all three cases. Only the
//! published graph can request synthesis, and a partial receipt remains partial.
use super::*;
use crate::{deployment::GraphVersion, graph};

fn publish(manager: &DeploymentManager, mode: &str) {
    let (config, _, draft) = manager.graph_state().unwrap();
    let mut edit = draft.clone();
    edit.revision += 1;
    edit.graph = graph::templates(&config).remove(mode).unwrap();
    if mode == "spoken" {
        edit.graph.groups.push(graph::Group {
            id: "audio_reply".into(),
            members: vec!["native".into(), "tts".into()],
        });
    }
    manager.save_graph(&config, &draft, &edit).unwrap();
    let (_, _, saved) = manager.graph_state().unwrap();
    assert_eq!(edit, saved);
    let plan = graph::compile(&saved.graph, &config).unwrap();
    manager
        .publish_graph(
            &config,
            &saved,
            GraphVersion {
                graph: saved.graph.clone(),
                layout: saved.layout.clone(),
                version: config.version + 1,
                conversion_destination: None,
                plan: plan.clone(),
            },
        )
        .unwrap();
    let snapshot = manager.snapshot().unwrap();
    assert_eq!(snapshot.version, 2);
    assert_eq!(snapshot.graph.as_deref(), Some(&plan));
}

fn check_speech_trace(f: &Fixture) {
    let events = f.conversation.events.lock().unwrap();
    let index = |name: &str| events.iter().position(|e| e.event_type == name).unwrap();
    let done = index("generation_finished");
    assert!(index("model_step") < done && done < index("tts_call"));
    assert_eq!(events[done].payload["response_chars"], 3);
    assert_eq!(events[done].payload["audio_streamed"], false);
    let step = &events[index("model_step")].payload;
    assert_eq!(step["node_path"], "audio_reply/native");
    assert_eq!(step["deployment_version"], 2);
    let start = &events[index("turn_started")].payload;
    assert_eq!(start["graph"]["steps"]["tts"], "audio_reply/tts");
}

async fn exercise(mut f: Fixture, playback: Option<bool>) {
    let wire = Wire::start(false).await;
    let config = wire.config(&["text", "multimodal", "multimodal_stream"], false);
    let path = &config.config_path;
    let mut raw: toml::Value = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    raw["deployment"]
        .as_table_mut()
        .unwrap()
        .insert("tts".into(), "gpt_sovits".into());
    raw["deployment"]["gpt_sovits"]["endpoint"] = format!("{}/tts", wire.root).into();
    let mut file = toml::to_string(&raw).unwrap();
    file.push_str("\n[profiles.voice.default]\n");
    std::fs::write(path, file).unwrap();
    let config = ServerConfig::load(path).unwrap();
    let speech = wire.install(&mut f, &config);
    let mode = if playback.is_some() {
        "spoken"
    } else {
        "native"
    };
    publish(&f.modules.deployment, mode);
    assert_eq!(speech.calls(), 0);
    assert!(wire.calls.lock().unwrap().is_empty());

    // Advertise streaming on both sides. A graph with a TTS step must still
    // wait for the model's final text and synthesize the entire reply once.
    f.output = Arc::new(OutputChannel {
        owner: Some(OWNER),
        playback_fixture: playback,
        streaming: true,
        ..Default::default()
    });
    f.channels = Arc::new(ChannelRegistry::new());
    f.channels.register(f.output.clone()).await.unwrap();
    f.policy.conversation.streaming_enabled = true;
    send(&f, direct(&f, "private detector words"))
        .await
        .unwrap();
    {
        let calls = wire.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        if playback.is_some() {
            assert!(calls[0].0.ends_with(":generateContent"));
        }
        check_parts(&calls[0].1, SOURCE, None);
    }
    let expected = usize::from(playback.is_some());
    assert_eq!(speech.calls(), expected);
    {
        let audio = f.output.audio.lock().unwrap();
        assert_eq!(audio.len(), expected);
        assert!(
            audio
                .iter()
                .all(|payload| payload.source == AudioSource::Tts)
        );
    }
    let evidence = "conversation_turn_accounting WHERE audit_complete AND model_requests=1
            AND native_audio_replies=0 AND direct_audio_inputs=1 AND independent_stt_calls=0";
    assert_eq!(count(&f, evidence).await, 1);
    let committed = playback != Some(false);
    assert_eq!(
        count(&f, "chat_messages WHERE role='assistant' AND content='ack'").await,
        i64::from(committed)
    );
    if let Some(full) = playback {
        check_speech_trace(&f);
        assert_eq!(
            count(
                &f,
                "conversation_turn_accounting WHERE tts_calls=1 AND submitted_frames=200"
            )
            .await,
            1
        );
        let (status, presented) = if full {
            ("completed", 200)
        } else {
            ("cancelled", 100)
        };
        let receipt = format!(
            "deliveries WHERE media_kind='audio' AND status='{status}'
                 AND accepted_frames=200 AND submitted_frames=200 AND presented_frames={presented}"
        );
        assert_eq!(count(&f, &receipt).await, 1);
        assert_eq!(
            count(&f, "delivery_responses WHERE status='interrupted'").await,
            i64::from(!full)
        );
        eprintln!(
            "P5-04 {mode} model=1 independent_stt=0 tts=1 submitted=200 presented={presented} status={status}"
        );
    } else {
        assert_eq!(
            count(
                &f,
                "conversation_turn_accounting WHERE tts_calls=0 AND history_committed"
            )
            .await,
            1
        );
        assert_eq!(count(&f, "deliveries WHERE media_kind='audio'").await, 0);
        eprintln!("P5-04 {mode} model=1 independent_stt=0 tts=0 audio=0");
    }
}

#[tokio::test]
async fn p5_04_published_spoken_synthesizes_once_and_honors_partial_playback() {
    for playback in [Some(true), Some(false), None] {
        with_linked_fixture(move |f| exercise(f, playback)).await;
    }
}
