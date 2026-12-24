//! Exercise the negotiated session, including delivery, native-control
//! receipts and the real task journal. Only detector replies are scripted.
use super::*;
use voice::OutputDecision::*;

async fn dialogue_session<F, Fut>(test: F)
where
    F: FnOnce(Harness) -> Fut,
    Fut: Future<Output = ()>,
{
    with_harness_policy(
        Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        }),
        AUTH_RECHECK,
        false,
        false,
        test,
    )
    .await;
}

async fn say(h: &mut Harness, state: TurnState, text: &str) -> voice::TurnEvidence {
    h.speech().await;
    h.call().await.answer_text(state, text);
    evidence_payload(&h.event().await).clone()
}

async fn lookup(h: &mut Harness) -> RecognizedVoiceInput {
    assert!(
        say(h, TurnState::Complete, "查明天去上海的车票")
            .await
            .response_enqueued
    );
    h.input.recv().await.unwrap()
}

async fn gap(h: &mut Harness) {
    for _ in 0..7 {
        h.silence().await;
    }
}

#[tokio::test]
async fn only_stable_continue_releases_wait_and_original_producer() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let out = first.output.as_ref().unwrap().producer.output();
        assert_eq!(
            say(&mut h, TurnState::Incomplete, "先停一下")
                .await
                .output_decision(),
            PauseRequested
        );
        for (state, text) in [
            (TurnState::Complete, "嗯"),
            (TurnState::Incomplete, "我在听"),
        ] {
            assert_eq!(say(&mut h, state, text).await.output_decision(), Unchanged);
            assert!(out.is_held());
        }
        assert_eq!(
            say(&mut h, TurnState::Backchannel, "接着说")
                .await
                .output_decision(),
            Unchanged
        );
        for _ in 0..6 {
            h.silence().await;
        }
        h.capture_barrier(151).await;
        assert!(h.calls.try_recv().is_err() && out.is_held());
        h.silence().await;
        h.call()
            .await
            .answer_text(TurnState::Incomplete, "接着说。");
        assert_eq!(
            evidence_payload(&h.event().await).output_decision(),
            ResumeRequested
        );
        tokio::time::timeout(Duration::from_secs(2), out.wait_open())
            .await
            .unwrap()
            .unwrap();
        assert!(!first.cancel.is_cancelled() && h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn agreement_during_a_reply_cannot_create_work_or_lift_a_hold() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let out = first.output.as_ref().unwrap().producer.output();
        for words in ["对，就是这样。", "对没错", "对，是这样"] {
            let ev = say(&mut h, TurnState::Complete, words).await;
            assert!(ev.accepted_task_ids.is_empty());
            assert_eq!(ev.output_decision(), Unchanged);
            assert!(out.is_alive() && !out.is_held());
        }
        say(&mut h, TurnState::Wait, "请等一下").await;
        for words in ["对就是这样", "请不要停下来"] {
            let ev = say(&mut h, TurnState::Complete, words).await;
            assert_eq!(ev.output_decision(), Unchanged);
            assert!(ev.accepted_task_ids.is_empty() && out.is_held());
        }
        let ev = say(&mut h, TurnState::Complete, "接着讲吧").await;
        assert_eq!(ev.output_decision(), ResumeRequested);
        tokio::time::timeout(Duration::from_secs(2), out.wait_open())
            .await
            .unwrap()
            .unwrap();
        assert!(ev.accepted_task_ids.is_empty() && !first.cancel.is_cancelled());
        let ev = say(&mut h, TurnState::Complete, "对，就是这样，另外帮我看天气").await;
        assert_eq!(ev.accepted_task_ids.len(), 1);
        assert!(out.is_alive());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn conversational_stop_phrasing_ends_the_reply_only() {
    for (state, words) in [
        (TurnState::Wait, "嗯嗯停止播放"),
        (TurnState::Wait, "不要再说了"),
        (TurnState::Complete, "说到这里就行了"),
    ] {
        dialogue_session(|mut h| async move {
            let first = lookup(&mut h).await;
            let ev = say(&mut h, state, words).await;
            assert_eq!(ev.output_decision(), Cancelled);
            assert!(ev.accepted_task_ids.is_empty());
            assert!(first.cancel.is_cancelled() && h.input.try_recv().is_err());
            h.finish().await;
        })
        .await;
    }
}

#[tokio::test]
async fn stale_or_contradictory_review_cannot_unpause_or_admit_a_task() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let out = first.output.as_ref().unwrap().producer.output();
        say(&mut h, TurnState::Wait, "等一下").await;
        say(&mut h, TurnState::Incomplete, "继续").await;
        gap(&mut h).await;
        h.call().await.answer_text(TurnState::Complete, "帮我订票");
        let event = h.event().await;
        let result = evidence_payload(&event);
        assert_eq!(result.output_decision(), Unchanged);
        assert!(result.accepted_task_ids.is_empty() && out.is_held());

        say(&mut h, TurnState::Incomplete, "继续").await;
        gap(&mut h).await;
        let stale = h.call().await;
        h.speech().await;
        h.capture_barrier(152).await;
        stale.answer_text(TurnState::Complete, "继续");
        h.call()
            .await
            .answer_text(TurnState::Complete, "继续解释另一个问题");
        let event = h.event().await;
        let evidence = evidence_payload(&event);
        assert_eq!(evidence.output_decision(), Unchanged);
        assert_eq!(evidence.accepted_task_ids.len(), 1);
        assert!(out.is_held() && !first.cancel.is_cancelled() && h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn quoted_wait_does_not_stop_and_a_stopped_output_cannot_be_revived() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let out = first.output.as_ref().unwrap().producer.output();
        for phrase in [
            "嗯嗯，他说不要再说了",
            "嗯……请不要停止播放",
            "他说别说了",
            "如果我说停止播放",
            "“等一下”是什么意思",
            "不要停止播放",
            "别停，接着讲",
        ] {
            let ev = say(&mut h, TurnState::Wait, phrase).await;
            assert_eq!(ev.output_decision(), Unchanged);
            assert!(!out.is_held() && out.is_alive());
        }
        assert_eq!(
            say(&mut h, TurnState::Wait, "不用说了")
                .await
                .output_decision(),
            Cancelled
        );
        assert!(first.cancel.is_cancelled());
        assert_eq!(
            say(&mut h, TurnState::Complete, "继续")
                .await
                .output_decision(),
            Unchanged
        );
        assert!(h.input.try_recv().is_err());
        assert!(
            say(&mut h, TurnState::Complete, "继续解释另一个问题")
                .await
                .response_enqueued
        );
        assert_eq!(
            h.input.recv().await.unwrap().transcript,
            "继续解释另一个问题"
        );
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn a_revision_during_explicit_wait_only_runs_on_continue() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let id = first
            .output
            .as_ref()
            .unwrap()
            .producer
            .dialogue_task
            .unwrap()
            .0;
        say(&mut h, TurnState::Wait, "等一下").await;
        let change = say(&mut h, TurnState::Complete, "是周六，刚才我说错了").await;
        assert_eq!(change.output_decision(), Cancelled);
        assert_eq!(change.accepted_task_ids, [id.to_string()]);
        assert!(first.cancel.is_cancelled() && !change.response_enqueued);
        say(&mut h, TurnState::Backchannel, "嗯").await;
        assert!(h.input.try_recv().is_err());
        say(&mut h, TurnState::Complete, "继续").await;
        let Some(session_event::Payload::TaskAdmitted(start)) = h.event().await.payload else {
            panic!("missing deferred revision")
        };
        assert_eq!(start.revision, 2);
        let next = h.input.recv().await.unwrap();
        assert_eq!(
            next.output.as_ref().unwrap().producer.dialogue_task,
            Some((id, 2))
        );
        assert!(next.transcript.contains("周六"));
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn unfinished_repair_cannot_start_a_replacement_or_a_second_attempt() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let repair = say(&mut h, TurnState::Incomplete, "把车票改到").await;
        assert_eq!(repair.output_decision(), PauseRequested);
        assert!(repair.accepted_task_ids.is_empty());
        gap(&mut h).await;
        h.call()
            .await
            .answer_text(TurnState::Complete, "把车票改到");
        let ev = h.event().await;
        let prompt = evidence_payload(&ev);
        assert!(!prompt.clarification.is_empty() && prompt.accepted_task_ids.is_empty());
        assert!(!prompt.response_enqueued && h.input.try_recv().is_err());
        drop(first);
        assert!(matches!(
            h.event().await.payload,
            Some(session_event::Payload::TaskAdmitted(_))
        ));
        let notice = h.input.recv().await.unwrap();
        assert_eq!(
            notice
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_notice
                .as_ref(),
            Some(&prompt.clarification)
        );
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn long_pause_boundary_compacts_one_task_without_renewing_its_source() {
    dialogue_session(|mut h| async move {
        for _ in 0..170 {
            h.speech_frame().await;
        }
        gap(&mut h).await;
        let call = h.call().await;
        assert_eq!(call.2.duration_ms(), 17700);
        call.answer_text(TurnState::Incomplete, "我想查一下明天");
        assert!(
            evidence_payload(&h.event().await)
                .accepted_task_ids
                .is_empty()
        );
        assert!(h.input.try_recv().is_err());
        let mark = chrono::Utc::now();
        for _ in 0..170 {
            h.speech_frame().await;
        }
        gap(&mut h).await;
        let call = h.call().await;
        assert_eq!(call.2.duration_ms(), 17700);
        call.answer_text(TurnState::Complete, "去杭州的车票");
        assert!(evidence_payload(&h.event().await).response_enqueued);
        let only = h.input.recv().await.unwrap();
        assert_eq!(only.transcript, "我想查一下明天，去杭州的车票");
        assert!(only.source_received_at <= mark);
        let voice = only.audio.as_ref().unwrap();
        let facts = voice.facts();
        assert_eq!(facts["detector_calls"], 2);
        assert_eq!(facts["intervals"][0]["start"], 0);
        assert_eq!(facts["intervals"][0]["end"], 283200);
        assert_eq!(facts["intervals"][1]["start"], 283200);
        assert_eq!(facts["intervals"][1]["end"], 566400);
        assert_eq!(voice.wav().unwrap().len(), 44 + 566400 * 2);
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn unbroken_overflow_clarifies_once_and_the_same_session_still_works() {
    dialogue_session(|mut h| async move {
        for _ in 0..350 {
            h.speech_frame().await;
        }
        h.capture_barrier(153).await;
        assert!(h.input.try_recv().is_err() && h.calls.try_recv().is_err());
        gap(&mut h).await;
        assert!(matches!(
            h.event().await.payload,
            Some(session_event::Payload::TaskAdmitted(_))
        ));
        let notice = h.input.recv().await.unwrap();
        let session = notice.session_id;
        assert_eq!(
            notice
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_notice
                .as_deref(),
            Some(intent::RESTATE)
        );
        assert!(h.calls.try_recv().is_err());
        assert!(notice.audio.is_none());
        drop(notice);
        gap(&mut h).await;
        let next = lookup(&mut h).await;
        assert_eq!(next.session_id, session);
        assert_eq!(next.transcript, "查明天去上海的车票");
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[test]
fn repair_needs_a_change_and_cannot_be_a_quotation() {
    for text in ["把车票改到", "改为", "我说错了", "不对"] {
        assert!(
            dialogue::correction(text) && dialogue::missing_change(text),
            "{text}"
        );
    }
    for text in ["是周六，刚才我说错了", "是后天，刚才说错了", "换到下周二"]
    {
        assert!(
            dialogue::correction(text) && !dialogue::missing_change(text),
            "{text}"
        );
    }
    for text in [
        "如果把车票改到周五",
        "他说把车票改到周五",
        "另外，帮我改到周五",
        "不是明天吗？",
    ] {
        assert!(!dialogue::correction(text), "{text}");
    }
}

#[tokio::test]
async fn a_control_word_as_the_tail_of_a_long_statement_cannot_release_wait() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let out = first.output.as_ref().unwrap().producer.output();
        say(&mut h, TurnState::Wait, "等一下").await;
        for _ in 0..160 {
            h.speech_frame().await;
        }
        gap(&mut h).await;
        h.call()
            .await
            .answer_text(TurnState::Incomplete, "接下来我要引用的是");
        h.event().await;
        let suffix = say(&mut h, TurnState::Complete, "继续").await;
        assert!(suffix.accepted_task_ids.is_empty() && !suffix.clarification.is_empty());
        assert!(out.is_held() && !first.cancel.is_cancelled());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn a_negative_condition_alone_never_submits_a_replacement() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let partial = say(&mut h, TurnState::Complete, "不是明天").await;
        assert!(partial.accepted_task_ids.is_empty());
        assert!(!first.cancel.is_cancelled() && h.input.try_recv().is_err());
        let change = say(&mut h, TurnState::Complete, "不是明天，改成周五").await;
        assert!(change.response_enqueued);
        let next = h.input.recv().await.unwrap();
        let id = first
            .output
            .as_ref()
            .unwrap()
            .producer
            .dialogue_task
            .unwrap()
            .0;
        assert_eq!(
            next.output.as_ref().unwrap().producer.dialogue_task,
            Some((id, 2))
        );
        assert!(next.transcript.contains("周五") && first.cancel.is_cancelled());
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn a_short_unfamiliar_overlap_requires_matching_words_before_admission() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        for (hypothesis, review, expected) in [("我听这个", "嗯", 0), ("查天气", "查天气", 1)]
        {
            // 800 ms voiced + the VAD silence hangover + the first check.
            for i in 0..17 {
                let value = if i < 8 { 1200_i16 } else { 0 };
                h.audio
                    .send(Ok(DeviceFrame {
                        payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                            sequence: h.sequence,
                            sample_offset: h.sequence * 1600,
                            pcm_s16le: value.to_le_bytes().repeat(1600),
                            speech_active: i < 15,
                        })),
                    }))
                    .await
                    .unwrap();
                h.sequence += 1;
            }
            let call = h.call().await;
            assert_eq!(call.2.duration_ms(), 1100);
            call.answer_text(TurnState::Complete, hypothesis);
            assert!(
                evidence_payload(&h.event().await)
                    .accepted_task_ids
                    .is_empty()
            );
            gap(&mut h).await;
            let call = h.call().await;
            assert_eq!(call.2.duration_ms(), 1500);
            call.answer_text(TurnState::Complete, review);
            let result = h.event().await;
            assert_eq!(evidence_payload(&result).accepted_task_ids.len(), expected);
            assert!(!first.cancel.is_cancelled() && h.input.try_recv().is_err());
        }
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn inconsistent_replacement_of_a_date_cannot_become_a_new_destination() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let change = say(&mut h, TurnState::Complete, "不对是西宁").await;
        assert_eq!(change.output_decision(), PauseRequested);
        gap(&mut h).await;
        h.call()
            .await
            .answer_text(TurnState::Complete, "不对是星期二");
        let event = h.event().await;
        let ev = evidence_payload(&event);
        assert!(!ev.clarification.is_empty());
        assert!(ev.accepted_task_ids.is_empty() && !ev.response_enqueued);
        assert!(!first.cancel.is_cancelled() && h.input.try_recv().is_err());
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn a_paused_revision_does_not_dispatch_on_reconnect_or_acknowledgement() {
    dialogue_session(|mut first| async move {
        let lookup = lookup(&mut first).await;
        let id = lookup
            .output
            .as_ref()
            .unwrap()
            .producer
            .dialogue_task
            .unwrap()
            .0;
        say(&mut first, TurnState::Wait, "等一下").await;
        let revised = say(&mut first, TurnState::Complete, "把车票改到周六").await;
        assert_eq!(revised.accepted_task_ids, [id.to_string()]);
        assert!(lookup.cancel.is_cancelled());
        first.events.close();
        first.join().await.unwrap();
        let mut second = Harness::with_channel(
            first.channel.clone(),
            first.cancel.child_token(),
            first.delivery.clone(),
            AUTH_RECHECK,
            None,
            false,
        )
        .await;
        second.silence().await;
        second.capture_barrier(159).await;
        let premature = tokio::time::timeout(Duration::from_millis(250), second.input.recv()).await;
        assert!(
            premature.is_err(),
            "reconnect dispatched a held task before Continue"
        );
        say(&mut second, TurnState::Backchannel, "嗯").await;
        assert!(second.input.try_recv().is_err());
        say(&mut second, TurnState::Complete, "继续").await;
        assert!(matches!(
            second.event().await.payload,
            Some(session_event::Payload::TaskAdmitted(_))
        ));
        let active = second.input.recv().await.unwrap();
        assert_eq!(
            active.output.as_ref().unwrap().producer.dialogue_task,
            Some((id, 2))
        );
        assert_eq!(active.transcript, journal::RESTORE_PROMPT);
        assert!(active.audio.is_none());
        assert!(
            active
                .output
                .as_ref()
                .unwrap()
                .producer
                .claim_tool_admission("stale")
                .await
                .is_err()
        );
        second.finish().await;
    })
    .await;
}

#[tokio::test]
async fn p1_03_callback_is_claimed_once_after_disconnect_and_usage_is_not_reset() {
    dialogue_session(|mut first| async move {
        let input = lookup(&mut first).await;
        let producer = &input.output.as_ref().unwrap().producer;
        let (id, _) = producer.dialogue_task.unwrap();
        let generation = Uuid::new_v4();
        let steps = serde_json::json!([
            {"request_bytes": 1024, "cost_usd": 0.125, "proposed_tools": 3},
            {"request_bytes": 9, "cost_usd": null}
        ]);
        producer.record_turn_usage(generation, steps.clone()).await.unwrap();
        producer.record_turn_usage(generation, steps).await.unwrap();
        assert!(producer.record_turn_usage(generation, serde_json::json!([])).await.is_err());
        producer.claim_tool_admission("original").await.unwrap();
        first.events.close();
        first.join().await.unwrap();
        let db = first.delivery.dialogue_db();
        let recovered = journal::recover(db, Uuid::from_u128(7), "device", 7, 11, None).await.unwrap();
        assert!(!recovered.wait_for_continue && recovered.watching.is_empty());
        assert!(recovered.pending.len()==1 && recovered.pending[0].awaiting_receipt);
        let mut watching = std::collections::HashSet::from([id]);
        let mut pending = Default::default();
        let mut wait = journal::ReceiptWait::default();
        wait.arm(db, &watching).await.unwrap();
        let now = wait.wait().await.unwrap();
        wait.deadline = journal::queue_final_receipts(db, &mut watching, &mut pending, now).await.unwrap();
        assert!(pending.is_empty() && wait.deadline.is_some());

        // No receipt exists yet. An unrelated call key must not wake us.
        producer.record_tool_rejection("different", "invalid_input").await.unwrap();
        assert!(wait.wait().now_or_never().is_none());
        producer.record_tool_rejection("original", "unauthorized").await.unwrap();
        producer.record_tool_rejection("original", "invalid_input").await.unwrap();
        let now = tokio::time::timeout(Duration::from_secs(2), wait.wait()).await.unwrap().unwrap();
        let barrier = tokio::sync::Barrier::new(3);
        let claim = || async {
            let mut local = watching.clone();
            let mut ready = Default::default();
            barrier.wait().await;
            let deadline = journal::queue_final_receipts(db, &mut local, &mut ready, now).await.unwrap();
            assert!(local.is_empty() && deadline.is_none());
            ready
        };
        let (mut a, mut b, mut c) = tokio::join!(claim(), claim(), claim());
        a.append(&mut b);
        a.append(&mut c);
        assert_eq!(a.len(), 1);
        let notice = a[0].notice.as_deref().unwrap();
        assert!(notice.contains("没有执行权限") && !notice.contains("参数不符合要求"));
        assert!(producer.claim_tool_admission("retry").await.is_err());
        drop(wait);

        // Disconnect between the atomic claim and presentation. Reconnect
        // may offer the undelivered notice, never a second model/tool run.
        let mut second = Harness::with_channel(
            first.channel.clone(),
            first.cancel.child_token(),
            first.delivery.clone(),
            AUTH_RECHECK,
            None,
            false,
        ).await;
        second.silence().await;
        let replay = tokio::time::timeout(Duration::from_secs(2), second.input.recv()).await.unwrap().unwrap();
        let read = &replay.output.as_ref().unwrap().producer;
        assert_eq!(read.dialogue_task, Some((id, 1)));
        assert_eq!(read.dialogue_attempt, 2);
        assert_eq!(read.prior_tool_calls, 3);
        assert_eq!((read.prior_steps, read.prior_bytes, read.prior_cost_usd), (2,1033,0.125));
        assert!(read.dialogue_notice.is_some());
        assert!(read.claim_tool_admission("retry").await.is_err());
        println!("P1-03 concurrent_callbacks=3 claimed_once=1 attempts=2 prior_steps=2 prior_bytes=1033 conflicting_receipt_overwrites=0");
        drop(replay);
        second.finish().await;
    }).await;
}

#[tokio::test]
async fn p1_03_only_the_original_positive_deadline_wakes_an_idle_dependency() {
    let database = TestDatabase::new().await;
    let db = &database.db;
    let id = Uuid::new_v4();
    db.execute(sea_orm::Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres,
        "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,ordinal,lookup_attempt,admission_key)
         VALUES($1,$2,'device',7,11,clock_timestamp(),1,0,$3,'only')",
        [id.into(),Uuid::from_u128(7).into(),Uuid::new_v4().into()])).await.unwrap();
    let mut watching = std::collections::HashSet::from([id]);
    let mut pending = Default::default();
    let mut wait = journal::ReceiptWait::default();
    wait.arm(db, &watching).await.unwrap();
    let now = wait.wait().await.unwrap();
    wait.deadline = journal::queue_final_receipts(db, &mut watching, &mut pending, now)
        .await
        .unwrap();
    let (until, instant) = wait.deadline.unwrap();
    tokio::time::pause();
    let delay = instant.duration_since(tokio::time::Instant::now());
    assert!(delay > Duration::from_secs(100));
    tokio::time::advance(delay - Duration::from_secs(1)).await;
    assert!(wait.wait().now_or_never().is_none());
    tokio::time::advance(Duration::from_secs(1)).await;
    let expired = wait.wait().await.unwrap();
    tokio::time::resume();
    assert!(expired >= until);
    assert!(
        journal::queue_final_receipts(db, &mut watching, &mut pending, expired)
            .await
            .unwrap()
            .is_none()
    );
    assert!(watching.is_empty() && pending.is_empty());
    db.execute_unprepared(
        "UPDATE voice_todos SET admission_rejections='{\"only\":\"unauthorized\"}'",
    )
    .await
    .unwrap();
    let recovered = journal::recover(db, Uuid::from_u128(7), "device", 7, 11, None)
        .await
        .unwrap();
    assert!(recovered.pending.is_empty() && recovered.watching.is_empty());
    let status = db
        .query_one(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT terminal FROM voice_todos",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<String>("", "terminal")
        .unwrap();
    assert_eq!(status, "expired");
    println!("P1-03 premature_wakes=0 deadline_wakes=1 late_outputs=0");
    drop(wait);
    database.cleanup().await;
}

#[tokio::test]
async fn p1_04_stop_after_tool_admission_does_not_rearm_a_late_result() {
    dialogue_session(|mut h| async move {
        let input = lookup(&mut h).await;
        let producer = &input.output.as_ref().unwrap().producer;
        producer.claim_tool_admission("original").await.unwrap();
        assert_eq!(say(&mut h, TurnState::Wait, "不用说了").await.output_decision(), Cancelled);
        assert!(input.cancel.is_cancelled());
        producer.record_tool_rejection("original", "unauthorized").await.unwrap();
        let db = h.delivery.dialogue_db();
        let recovered = journal::recover(db, Uuid::from_u128(7), "device", 7, 11, None).await.unwrap();
        assert!(recovered.pending.is_empty() && recovered.watching.is_empty());
        let row = db.query_one(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres,
            "SELECT terminal,attempt,admission_rejections->>admission_key AS receipt FROM voice_todos")).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("","terminal").unwrap(),"cancelled");
        assert_eq!(row.try_get::<Uuid>("","attempt").unwrap(),input.request_id);
        assert_eq!(row.try_get::<String>("","receipt").unwrap(),"unauthorized");
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    }).await;
}

#[tokio::test]
async fn p1_05_wait_rechecks_persona_and_does_not_restart_lost_native_state() {
    dialogue_session(|mut h| async move {
        let input = lookup(&mut h).await;
        let producer = &input.output.as_ref().unwrap().producer;
        let db = h.delivery.dialogue_db();
        let owner = Uuid::from_u128(7);
        db.execute(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO user_persona_overrides(user_id,persona_id,behavior_guidelines)
                SELECT $1,persona_id,'changed' FROM active_persona_version($1)",
            [owner.into()],
        ))
        .await
        .unwrap();
        assert!(producer.claim_tool_admission("after_change").await.is_err());
        h.events.close();
        h.join().await.unwrap();
        let db = h.delivery.dialogue_db();
        let recovered = journal::recover(db, owner, "device", 7, 11, None)
            .await
            .unwrap();
        assert!(recovered.pending.is_empty() && recovered.watching.is_empty());
        db.execute_unprepared("DELETE FROM user_persona_overrides")
            .await
            .unwrap();
        let recovered = journal::recover(db, owner, "device", 7, 11, None)
            .await
            .unwrap();
        assert!(recovered.pending.is_empty() && recovered.watching.is_empty());
        let row = db
            .query_one(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT terminal,attempt_count FROM voice_todos",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.try_get::<String>("", "terminal").unwrap(),
            "native_state_lost"
        );
        assert_eq!(row.try_get::<i32>("", "attempt_count").unwrap(), 1);
    })
    .await;
}

fn checked_wav(input: &RecognizedVoiceInput, expected: &[u8]) -> serde_json::Value {
    let voice = input.audio.as_ref().expect("leased source");
    voice.validate(input).unwrap();
    let wav = voice.wav().unwrap();
    let (pcm, rate, channels) = crate::modules::delivery::audio::pcm16_wav(&wav).unwrap();
    assert_eq!((rate, channels), (16_000, 1));
    assert!(&wav[pcm] == expected, "decoded samples differ");
    let facts = voice.facts();
    assert_eq!(facts["source_id"], input.session_id.to_string());
    assert_eq!(facts["sample_frames"], expected.len() / 2);
    assert_eq!(facts["generation_epoch"], input.generation_epoch);
    assert_eq!(facts["time_base"], "1/16000");
    assert_eq!(facts["format"], "pcm_s16le");
    facts
}

#[tokio::test]
async fn p3_01_same_words_distinct_pauses_exact_window_no_sentinels() {
    with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
        let available = h.clip_budget.available_permits();
        for pause in [1, 4] {
            let first = h.sequence + 1;
            h.samples(false, 30_001).await;
            let mut expected = Vec::new();
            for (speech, level) in [(false, 101), (false, 102), (false, 103), (true, 1040)]
                .into_iter()
                .chain(std::iter::repeat_n((false, 0), pause))
                .chain([(true, -1200)])
                .chain(std::iter::repeat_n((false, 0), 7))
            {
                h.samples(speech, level).await;
                expected.extend(level.to_le_bytes().repeat(1600));
            }
            let end = h.sequence * 1600;
            let call = h.call().await;
            assert!(call.2.as_bytes() == expected);
            h.samples(false, -30_001).await;
            h.capture_barrier(300 + pause as u64).await;
            call.answer_text(TurnState::Complete, "same words");
            assert!(evidence_payload(&h.event().await).response_enqueued);
            let input = h.input.recv().await.unwrap();
            let facts = checked_wav(&input, &expected);
            assert_eq!(facts["intervals"][0]["start"], first * 1600);
            assert_eq!(facts["intervals"][0]["end"], end);
            assert_eq!(facts["intervals"][0]["model_start"], 0);
            assert_eq!(facts["intervals"][0]["model_end"], end - first * 1600);
            assert_eq!(facts["detector_calls"], 1);
            assert_eq!(
                available - h.clip_budget.available_permits(),
                expected.len()
            );
            drop(input);
            assert_eq!(available, h.clip_budget.available_permits());
            println!(
                "P3-01 pause_frames={} interval=[{},{end}) decoded_frames={} unexpected_samples=0",
                pause * 1600,
                first * 1600,
                expected.len() / 2
            );
        }
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn p3_01_split_on_prior_detector_pause_only_replace_and_deduplicate() {
    dialogue_session(|mut h| async move {
        let available = h.clip_budget.available_permits();
        let initial = lookup(&mut h).await;
        let task_id = initial.output.as_ref().unwrap().producer.dialogue_task.unwrap().0;
        let start = h.sequence * 1600;
        h.samples(true, 1100).await;
        for _ in 0..7 { h.samples(false, 201).await; }
        let split = h.sequence * 1600;
        let earlier = h.call().await;
        let correction = earlier.2.clone();
        earlier.answer_text(TurnState::Incomplete, "把车票改到周五");
        assert_eq!(evidence_payload(&h.event().await).output_decision(), PauseRequested);
        assert!(h.input.try_recv().is_err());
        h.samples(true,-1800).await;
        for _ in 0..7 { h.samples(false, 202).await; }
        let end = h.sequence * 1600;
        let complete = h.call().await;
        let second = complete.2.as_bytes().strip_prefix(correction.as_bytes()).unwrap().to_vec();
        complete.answer_text(TurnState::Complete, "把车票改到周五，另外查天气");
        let evidence = h.event().await;
        assert_eq!(evidence_payload(&evidence).accepted_task_ids.len(),2);
        let revised = h.input.recv().await.unwrap();
        assert_eq!(revised.output.as_ref().unwrap().producer.dialogue_task, Some((task_id,2)));
        assert!(initial.cancel.is_cancelled() && initial.audio.as_ref().unwrap().wav().is_err());
        let facts = checked_wav(&revised, correction.as_bytes());
        assert_eq!(facts["task_revision"],2);
        assert_eq!(facts["intervals"][0]["revision"],2);
        assert_eq!(facts["intervals"][0]["start"], start);
        assert_eq!(facts["intervals"][0]["end"], split);
        assert_eq!(facts["detector_calls"],1);
        assert!(h.input.try_recv().is_err());
        drop((initial,revised));
        let added = tokio::time::timeout(Duration::from_secs(2), h.input.recv()).await.unwrap().unwrap();
        let facts = checked_wav(&added,&second);
        assert_eq!(facts["task_revision"],1);
        assert_eq!(facts["intervals"][0]["revision"],3);
        assert_eq!(facts["intervals"][0]["detector_start"], start);
        assert_eq!(facts["intervals"][0]["start"], split);
        assert_eq!(facts["intervals"][0]["end"], end);
        assert_eq!(facts["detector_calls"],1);
        assert_ne!(added.output.as_ref().unwrap().producer.dialogue_task.unwrap().0,task_id);
        drop(added);
        assert_eq!(available,h.clip_budget.available_permits());
        println!("P3-01 split=[{start},{split}),[{split},{end}) overlap_removed={} revision=2 stale_audio=0 budget_delta=0",split-start);
        h.finish().await;
    }).await;
}

#[tokio::test]
async fn p3_01_one_detection_without_a_split_boundary_requests_restatement() {
    dialogue_session(|mut h| async move {
        let first = lookup(&mut h).await;
        let evidence = say(&mut h, TurnState::Complete, "把车票改到周五，另外查天气").await;
        assert_eq!(evidence.clarification, intent::RESTATE);
        assert!(!evidence.response_enqueued && evidence.accepted_task_ids.is_empty());
        assert!(!first.cancel.is_cancelled() && h.input.try_recv().is_err());
        drop(first);
        let notice = tokio::time::timeout(Duration::from_secs(2), h.input.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(notice.audio.is_none());
        assert!(
            notice
                .output
                .as_ref()
                .unwrap()
                .producer
                .claim_tool_admission("invalid")
                .await
                .is_err()
        );
        h.finish().await;
    })
    .await;
}

#[tokio::test]
async fn p3_06_queued_audio_checks_scope_and_returns_every_lease_on_revocation() {
    dialogue_session(|mut h| async move {
        let available = h.clip_budget.available_permits();
        let mut first = lookup(&mut h).await;
        let voice = first.audio.as_ref().unwrap();
        voice.validate(&first).unwrap();
        assert!(voice.wav().is_ok());
        let id = first.session_id;
        first.session_id = Uuid::new_v4();
        assert!(voice.validate(&first).is_err());
        first.session_id = id;
        let boot = first.device_boot_id;
        first.device_boot_id = Uuid::new_v4();
        assert!(voice.validate(&first).is_err());
        first.device_boot_id = boot;
        first.source_privacy_epoch += 1;
        assert!(voice.validate(&first).is_err());
        first.source_privacy_epoch -= 1;
        first.source_relationship_epoch += 1;
        assert!(voice.validate(&first).is_err());
        first.source_relationship_epoch -= 1;
        first.generation_epoch += 1;
        assert!(voice.validate(&first).is_err());
        first.generation_epoch -= 1;
        let old = std::mem::replace(&mut first.output.as_mut().unwrap().channel, Arc::new(AuthChannel::default()));
        assert!(voice.validate(&first).is_err());
        first.output.as_mut().unwrap().channel = old;
        voice.validate(&first).unwrap();
        let pending = say(&mut h,TurnState::Complete,"另外查天气").await;
        assert_eq!(pending.accepted_task_ids.len(),1);
        assert!(h.input.try_recv().is_err());
        assert_eq!(available-h.clip_budget.available_permits(),2*8*3200);
        h.channel.privacy_epoch.store(8, std::sync::atomic::Ordering::SeqCst);
        h.refresh(token(310)).await;
        assert_eq!(h.join().await.unwrap_err().code(),tonic::Code::PermissionDenied);
        assert!(first.cancel.is_cancelled());
        assert!(voice.validate(&first).is_err() && voice.wav().is_err());
        assert!(h.input.try_recv().is_err());
        drop(first);
        assert_eq!(available,h.clip_budget.available_permits());
        println!("P3-06 scope_rejections=6 revoked_outputs=1 stale_reads=0 released_pcm_bytes=51200 budget_delta=0");
    }).await;
}
