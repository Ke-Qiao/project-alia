//! HTTP skill changes and explicit focus share the admitted conversation binding.
use super::skills::{client, definition, response};
use super::*;
use alia_server::channels::adapter::{ChannelAdapter, ChannelCapabilities, ChannelEvent};
use alia_server::event::ServerEvent;
use alia_server::modules::delivery::transport::DeliveryTransport;
use alia_server::modules::memory::source::capture_source_epochs;
use alia_server::providers::adapter::ChatMessage;
use alia_server::state::AppState;
use serde_json::{Value, json};

const CHANNEL: &str = "conversation-input";
const SKILL: &str = "orchard_compass_fixture";
const PROMPT: &str = "SECRET_DOMAIN_CONTEXT_FOR_FINAL_MODEL_ONLY";

struct InputChannel;
impl ModuleLifecycle for InputChannel {
    fn name(&self) -> &'static str {
        "conversation-input-fixture"
    }
}
impl DeliveryTransport for InputChannel {
    fn channel_id(&self) -> &str {
        CHANNEL
    }
}
impl ChannelAdapter for InputChannel {
    fn channel_type(&self) -> &'static str {
        "test"
    }
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::default()
    }
}

#[derive(Clone, Default)]
struct ConversationProbe {
    answers: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
}
impl ConversationProbe {
    fn service(&self) -> LlmService {
        let fixture = self.clone();
        test_text("ConversationProbe", move |messages| {
            let fixture = fixture.clone();
            async move {
                fixture.answers.lock().unwrap().push(messages);
                Ok("A complete fixture answer.".into())
            }
        })
    }

    fn last_has(&self, text: &str) -> bool {
        self.answers
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .iter()
            .any(|m| m.role == "system" && m.content.contains(text))
    }
}

fn configure(f: &mut Fixture) {
    f.config.policies.conversation.streaming_enabled = false;
    f.config.policies.conversation.focus_enabled = true;
    f.config.policies.cache.enabled = false;
}

async fn turn(state: &AppState, owner: Uuid, text: &str) -> Uuid {
    let mut events = state.event_bus.subscribe();
    let epochs = capture_source_epochs(&state.db, owner).await.unwrap();
    state
        .event_bus
        .publish(ServerEvent::ChannelInput(ChannelEvent::TextMessage {
            channel_id: CHANNEL.into(),
            user_id: owner.to_string(),
            text: text.into(),
            source_received_at: chrono::Utc::now(),
            source_privacy_epoch: epochs.privacy_epoch,
            source_relationship_epoch: epochs.relationship_epoch,
        }));
    let session = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let ServerEvent::ConversationTurnCompleted {
                channel_id,
                user_uuid,
                session_id,
                ..
            } = events.recv().await.unwrap()
                && channel_id == CHANNEL
                && user_uuid == owner
            {
                return session_id;
            }
        }
    })
    .await
    .expect("Interaction did not commit the conversation turn");
    let history = state
        .modules
        .conversation
        .get_history(session, 30)
        .await
        .unwrap();
    assert!(
        history
            .iter()
            .any(|message| message.role == "user" && message.content == text)
    );
    assert_eq!(
        history
            .iter()
            .rev()
            .find(|message| message.role == "assistant")
            .unwrap()
            .content,
        "A complete fixture answer."
    );
    session
}

#[tokio::test]
async fn http_skill_catalog_drives_generation_without_a_second_model() {
    with_fixture(|mut f| async move {
        configure(&mut f);
        let probe = ConversationProbe::default();
        let runtime = f.builder().with_llm(probe.service())
            .with_channel(InputChannel).build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, token) = delivery::account(&state, "user").await;
        let url = format!("http://{}/api/v1/skills", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _stop_on_drop = stop.clone().drop_guard();
        let mut serving = tokio::spawn(runtime.run());
        let result = AssertUnwindSafe(async {
            let client = client();
            let item = format!("{url}/{SKILL}");
            let mut body = definition(SKILL, "orchard compass");
            body["description"] = json!("Find the orchard's marked compass points");
            body["prompt_template"] = json!(PROMPT);
            response(client.post(&url).bearer_auth(&token).json(&body), 200).await;
            turn(&state, owner, "Please explain this orchard compass request.").await;
            for field in [SKILL, "HTTP skill", "Find the orchard's marked compass points", "orchard compass", PROMPT] {
                assert!(probe.last_has(field), "missing skill field");
            }
            response(client.put(&item).bearer_auth(&token).json(&json!({"description":"Updated compass instructions","intent_patterns":["new compass"]})), 200).await;
            turn(&state, owner, "Describe the new compass.").await;
            assert!(probe.last_has("Updated compass instructions"));
            assert!(probe.last_has("new compass"));
            assert!(probe.last_has(PROMPT));
            turn(&state, owner, "Please explain this orchard compass request again.").await;
            assert!(probe.last_has(SKILL));
            assert!(!probe.last_has(PROMPT));

            response(client.put(&item).bearer_auth(&token).json(&json!({"enabled":false})), 200).await;
            turn(&state, owner, "Describe the new compass while disabled.").await;
            assert!(!probe.last_has(SKILL));
            assert!(!probe.last_has(PROMPT));
            response(client.put(&item).bearer_auth(&token).json(&json!({"enabled":true})), 200).await;
            response(client.delete(&item).bearer_auth(&token), 200).await;
            turn(&state, owner, "Describe the new compass after removing it.").await;
            assert!(!probe.last_has(SKILL));
            assert!(!probe.last_has(PROMPT));
            assert_eq!(probe.answers.lock().unwrap().len(), 5, "one request per answer");
        }).catch_unwind().await;
        stop.cancel();
        let joined = tokio::time::timeout(Duration::from_secs(5), &mut serving).await;
        if joined.is_err() { serving.abort(); let _ = serving.await; }
        joined.expect("conversation runtime must join").unwrap().unwrap();
        if let Err(error) = result { std::panic::resume_unwind(error); }
    }).await;
}

async fn sql_count(state: &AppState, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
    state
        .db
        .query_one(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            sql,
            values,
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "count")
        .unwrap()
}

async fn last_turn(state: &AppState, session: Uuid) -> (Uuid, Value) {
    let row = state.db.query_one(sea_orm::Statement::from_sql_and_values(
        sea_orm::DatabaseBackend::Postgres,
        "SELECT e.turn_id,e.payload,r.response_id FROM conversation_events e JOIN delivery_responses r ON r.request_id=e.turn_id WHERE e.session_id=$1 AND e.event_type='turn_started' ORDER BY e.created_at DESC,e.sequence DESC LIMIT 1",
        vec![session.into()],
    )).await.unwrap().unwrap();
    let _: Uuid = row.try_get("", "response_id").unwrap();
    (
        row.try_get("", "turn_id").unwrap(),
        row.try_get("", "payload").unwrap(),
    )
}

#[tokio::test]
async fn working_focus_rebinds_before_affect_and_replays_only_canonical_dialogue() {
    with_fixture(|mut f| async move {
        configure(&mut f);
        let probe = ConversationProbe::default();
        let runtime = f.builder().with_llm(probe.service())
            .with_channel(InputChannel).build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, _) = delivery::account(&state, "user").await;
        let stop = state.cancel_token.clone();
        let _stop_on_drop = stop.clone().drop_guard();
        let serving = tokio::spawn(runtime.run());
        let meal = "谢谢你，今晚去山野小馆吃酸汤鱼";
        let cat = "换个话题，猫猫跳我腿上了";
        let soft = "它的毛好软";
        let spicy = "回到之前的话题，还是点微辣吧，不然胃疼";
        let users = || probe.answers.lock().unwrap().last().unwrap().iter()
            .filter(|m| m.role == "user").map(|m| m.content.clone()).collect::<Vec<_>>();
        let session = turn(&state, owner, meal).await;
        let (first_id, _) = last_turn(&state, session).await;
        assert!(sql_count(&state, "SELECT count(*) FROM appraisal_records WHERE request_id=$1 AND status='active'", vec![first_id.into()]).await > 0);
        turn(&state, owner, cat).await;
        assert_eq!(users(), [cat]);
        let (reset_id, event) = last_turn(&state, session).await;
        assert_eq!(event["focus"], "reset");
        assert!(sql_count(&state,
            "SELECT count(*) FROM affect_projections p JOIN context_leases l ON l.context_id=p.context_id JOIN appraisal_records a ON a.owner_id=p.owner_id
             WHERE l.request_id=$1 AND a.request_id=$2 AND p.content->'appraisals' @> jsonb_build_array(jsonb_build_object('appraisal_id', a.appraisal_id))",
            vec![reset_id.into(), first_id.into()]).await > 0);
        turn(&state, owner, soft).await;
        assert_eq!(users(), [cat,soft]);
        turn(&state, owner, spicy).await;
        assert_eq!(users(), [meal,cat,soft,spicy]);
        let (_, recall) = last_turn(&state,session).await;
        assert_eq!(recall["focus"],"recall");
        assert_eq!(recall["model_generation"],event["model_generation"]);
        assert!(event["model_generation"].is_string());
        assert_eq!(probe.answers.lock().unwrap().len(), 4);
        stop.cancel();
        serving.await.unwrap().unwrap();
    }).await;
}
