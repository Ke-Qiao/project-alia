//! Production device input transport plus the independent native-output protocol.
use super::*;

#[tokio::test]
async fn p3_07_autoflow_device_wav_and_explicit_final_text_only() {
    for (registered, enabled) in [(false, false), (true, false), (true, true)] {
        with_linked_fixture(move |f| run_sample(f, registered, enabled)).await;
    }

    async fn run_sample(mut f: Fixture, registered: bool, enabled: bool) {
        let wire = Wire::start(false).await;
        let mut cfg = wire.config(&["text", "multimodal"], enabled);
        if registered {
            cfg.deployment
                .autoflow
                .synthesis
                .insert("reader".into(), format!("{}/tts", wire.root));
        }
        cfg.deployment.autoflow.enabled = vec!["chat".into()];
        if enabled {
            cfg.profiles
                .voice
                .insert("chosen".into(), Default::default());
            cfg.deployment.autoflow.voice = Some("chosen".into());
        }
        let tts = wire.install(&mut f, &cfg);
        send(&f, direct(&f, "private detector words"))
            .await
            .unwrap();
        assert_eq!(count(&f,"conversation_turn_accounting WHERE audit_complete AND direct_audio_inputs=1 AND independent_stt_calls=0 AND model_requests=1").await,1);
        {
            let calls = wire.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            check_parts(&calls[0].1, SOURCE, None);
        }
        let events = f.conversation.events.lock().unwrap();
        let decision = &events
            .iter()
            .find(|e| e.event_type == "turn_started")
            .unwrap()
            .payload["selection"];
        assert_eq!(decision["selected"], "chat");
        if enabled {
            assert_eq!(decision["requirements"], json!(["device_audio", "voice"]));
            assert_eq!(tts.voices(), [Some(String::from("chosen"))]);
        } else {
            assert_eq!(decision["requirements"], json!(["device_audio"]));
        }
        assert_eq!(
            tts.texts(),
            if enabled {
                vec![String::from("ack")]
            } else {
                vec![]
            }
        );
        assert_eq!(f.output.audio.lock().unwrap().len(), usize::from(enabled));
        eprintln!(
            "P3-07 registered={registered} enabled={enabled} wav=1 model=1 independent_stt=0 tts={} final_text_only=true",
            tts.calls()
        );
    }
}

#[tokio::test]
async fn p3_08_autoflow_required_voice_before_upload_and_native_exactly_once() {
    with_linked_fixture(|mut f| async move {
        let wire = Wire::start(false).await;
        let mut cfg = wire.config(&["text", "multimodal"], false);
        let tts = wire.install(&mut f, &cfg);
        send(&f, direct(&f, "")).await.unwrap();
        assert_eq!(wire.calls.lock().unwrap().len(), 1);
        assert_eq!(tts.calls(), 0);
        cfg.deployment.autoflow.voice = Some("unavailable-voice".into());
        let tts = wire.install(&mut f, &cfg);
        assert!(send(&f, direct(&f, "")).await.is_err());
        assert_eq!(wire.calls.lock().unwrap().len(), 1);
        assert_eq!(tts.calls(), 0);
        let events = f.conversation.events.lock().unwrap();
        let denied = &events
            .iter()
            .find(|e| e.event_type == "selection_rejected")
            .unwrap()
            .payload;
        assert_eq!(denied["selection"]["excluded"]["chat"], "voice");
        assert_eq!(denied["sent"], false);
    })
    .await;
    with_linked_fixture(|mut f| async move {
        let protocol = Arc::new(Probe::default());
        let tts = protocol.install(&mut f, Case::Complete);
        send(&f, direct(&f, "")).await.unwrap();
        verify_audio_only(&f, &protocol).await;
        assert_eq!(protocol.calls.load(Ordering::SeqCst), 1);
        assert_eq!(tts.calls(), 0);
        eprintln!(
            "P3-08 missing_voice_upload=0 native_model=1 native_delivery=1 frames={} tts=0",
            FINAL.len()
        );
    })
    .await;
}

#[tokio::test]
async fn p3_07_autoflow_device_ledger_tracks_selected_generation() {
    with_linked_fixture(run_sample).await;
    async fn run_sample(mut f: Fixture) {
        let text = Wire::start(false).await;
        let listener = Wire::start(false).await;
        let mut cfg = text.config(&["text"], false);
        let mut profile = cfg.deployment.profiles["chat"].clone();
        profile.provider = "listener".into();
        profile.model = "native-listener".into();
        profile.combinations.push("multimodal".into());
        cfg.deployment.profiles.insert("listener".into(), profile);
        let provider=serde_json::from_value(json!({"type":"gemini","base_url":format!("{}/v1beta",listener.root),"credential_env":""})).unwrap();
        cfg.deployment.providers.insert("listener".into(), provider);
        cfg.deployment.autoflow.enabled = vec!["chat".into(), "listener".into()];
        let tts = text.install(&mut f, &cfg);
        let mut request = direct(&f, "");
        let initial = request.deployment.as_ref().unwrap().conversation.generation;
        let selected = request.deployment.as_ref().unwrap().models["listener"].generation;
        assert_ne!(selected, initial);
        let producer = Arc::get_mut(&mut request.output.as_mut().unwrap().producer).unwrap();
        let binding = producer.dialogue_binding.clone();
        let db = f.conversation.db.as_ref().unwrap();
        let task = Uuid::new_v4();
        producer.dialogue_db = Some(db.clone());
        producer.dialogue_task = Some((task, 1));
        db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,ordinal,attempt,attempt_usage,model_generation)
               VALUES($1,$2,'test',41,0,$3,1,-1,$4,jsonb_build_object($4::uuid::text, '{}'::jsonb),$5)",
            [task.into(),OWNER.into(),request.source_received_at.into(),request.request_id.into(),initial.into()]
        )).await.unwrap();
        send(&f, request).await.unwrap();
        assert_eq!(
            binding.get().unwrap().deployment.conversation.generation,
            selected
        );
        assert_eq!(count(&f,&format!("voice_todos WHERE model_generation='{selected}' AND attempt_usage->attempt::text->>'generation'='{selected}' AND jsonb_array_length(attempt_usage->attempt::text->'steps')=1")).await,1);
        assert!(text.calls.lock().unwrap().is_empty());
        let calls = listener.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        check_parts(&calls[0].1, SOURCE, None);
        assert_eq!(tts.calls(), 0);
        eprintln!("P3-07 text_only=0 audio_listener=1 ledger_generation_matches=true steps=1");
    }
}
