//! P0-05 and P5-05 use the real publishers and two independent HTTP listeners.
use super::super::super::context::generate;
use super::*;
use crate::media::{NativePart, with_parts};
use crate::{
    config::ServerConfig,
    deployment::{DeploymentManager, GraphVersion},
    graph::{self, CompiledGraph, Group},
};
use axum::{Json, Router, http::Uri, response::IntoResponse, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;

struct Wire {
    origin: String,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    listener: tokio::task::JoinHandle<()>,
}

impl Wire {
    async fn start(gemini: bool) -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let capture = requests.clone();
        let app = Router::new().fallback(post(move |uri: Uri, Json(body): Json<Value>| {
            let capture = capture.clone();
            async move {
                let first = {
                    let mut requests = capture.lock().unwrap();
                    requests.push((uri.path().to_owned(), body));
                    requests.len() == 1
                };
                if !gemini {
                    return Json(json!({"id":"fixture","model":"new","choices":[{"index":0,
                        "message":{"role":"assistant","content":"new"},"finish_reason":"stop"}]}))
                    .into_response();
                }
                let part = if first {
                    json!({"functionCall":{"name":"memory_search",
                        "args":{"query":"fruit","max_results":1,"layers":["core"]}},
                        "thoughtSignature":"c2ln"})
                } else {
                    json!({"text":"original"})
                };
                let frame = json!({"candidates":[{
                    "content":{"role":"model","parts":[part]},"finishReason":"STOP"}]});
                (
                    [("Content-Type", "text/event-stream")],
                    format!("data: {frame}\n\n"),
                )
                    .into_response()
            }
        }));
        let listener = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            origin,
            requests,
            listener,
        }
    }
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.listener.abort()
    }
}

struct Install(std::path::PathBuf);
impl Install {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("alia-receipt-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn original(&self, wire: &Wire, alternate: Option<&Wire>) -> ServerConfig {
        let mut raw = include_str!("../../../../../../config/server.example.toml")
            .replace("type = \"openai\"", "type = \"gemini\"")
            .replace("api_family = \"chat_completions\"", "")
            .replace(
                "http://127.0.0.1:1234/v1",
                &format!("{}/v1beta", wire.origin),
            )
            .replace("qwen2.5-7b-instruct", "gemini-3-flash-preview")
            .replace(r#"["text", "text_stream", "text_tools"]"#, r#"["text","text_stream","text_tools","multimodal","multimodal_stream","multimodal_tools"]"#);
        if let Some(alternate) = alternate {
            // Both bindings already exist before admission. The graph update
            // cannot change a protocol by editing a provider in place.
            raw.push_str(&format!(
                r#"
[deployment.providers.alternate]
type = "openai"
base_url = "{}/v1"
api_family = "chat_completions"
credential_env = ""
[deployment.profiles.alternate]
provider = "alternate"
model = "new"
combinations = ["text", "text_tools"]
"#,
                alternate.origin
            ));
        }
        let path = self.0.join("server.toml");
        std::fs::write(&path, raw).unwrap();
        ServerConfig::load(&path).unwrap()
    }
    fn next(&self, wire: &Wire) -> ServerConfig {
        let raw = include_str!("../../../../../../config/server.example.toml")
            .replace("http://127.0.0.1:1234/v1", &format!("{}/v1", wire.origin))
            .replace("qwen2.5-7b-instruct", "new")
            .replace("[\"text\", \"text_stream\", \"text_tools\"]", "[\"text\"]");
        toml::from_str(&raw).unwrap()
    }
}
impl Drop for Install {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A real effect is already in the ledger, but its owner has not handed the
/// receipt back to Interaction yet. There is no sleep or timing assumption.
struct HeldReceipt {
    lose_reply: bool,
    inner: Arc<dyn crate::modules::execution::ToolExecution>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait]
impl crate::modules::execution::ToolExecution for HeldReceipt {
    async fn catalog(
        &self,
        owner: Uuid,
        offered: &[ToolDefinition],
    ) -> crate::modules::execution::types::ExecutionResult<HashMap<String, ToolPermit>> {
        self.inner.catalog(owner, offered).await
    }
    async fn wait_for_confirmation(
        &self,
        proposal: crate::modules::execution::types::EffectRecord,
        ctx: &ToolContext,
    ) -> crate::modules::execution::types::EffectRecord {
        self.inner.wait_for_confirmation(proposal, ctx).await
    }
    async fn invoke(
        &self,
        call: ToolCall,
        ctx: &ToolContext,
        expected: Option<&ToolPermit>,
    ) -> crate::modules::execution::types::ToolAdmission {
        let admission = self.inner.invoke(call, ctx, expected).await;
        assert!(matches!(
            admission,
            crate::modules::execution::types::ToolAdmission::Recorded(_)
        ));
        self.entered.notify_one();
        self.release.notified().await;
        if self.lose_reply {
            use crate::modules::execution::types::ToolAdmission;
            let ToolAdmission::Recorded(effect) = admission else {
                unreachable!()
            };
            return ToolAdmission::SubmissionUnconfirmed {
                key: effect.key,
                effect_id: Some(effect.effect_id),
            };
        }
        admission
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Revocation {
    None,
    Policy,
    Account,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Publication {
    Deployment,
    Graph,
}

#[tokio::test]
async fn p0_05_publication_while_receipt_is_held_pins_the_original_protocol_and_rechecks_authority()
{
    for (native, revoke) in [
        (false, Revocation::None),
        (true, Revocation::None),
        (true, Revocation::Policy),
        (true, Revocation::Account),
    ] {
        with_search_fixture(move |f, _| run_case(f, native, revoke, Publication::Deployment)).await;
    }
}

#[tokio::test]
async fn p5_05_graph_publication_pins_held_tool_receipts_then_rebinds_the_next_turn() {
    for revoke in [Revocation::None, Revocation::Policy, Revocation::Account] {
        with_search_fixture(move |f, _| run_case(f, true, revoke, Publication::Graph)).await;
    }
}

fn publish_alternate(manager: &DeploymentManager, before: &CompiledGraph) {
    let (config, graphs, draft) = manager.graph_state().unwrap();
    assert_eq!(graphs.active.plan, *before);
    assert_eq!(config.profiles.len(), 2);
    let mut edit = draft.clone();
    edit.revision += 1;
    edit.graph.budget = 1;
    for node in &mut edit.graph.nodes {
        match node.kind.as_str() {
            "scope" => node.scope.clear(),
            "native" => {
                node.profile = Some("alternate".into());
                edit.graph.groups.push(Group {
                    id: "new_branch".into(),
                    members: vec![node.id.clone()],
                });
            }
            _ => {}
        }
    }
    manager.save_graph(&config, &draft, &edit).unwrap();
    let (unchanged, _, saved) = manager.graph_state().unwrap();
    assert_eq!(saved, edit);
    assert_eq!(unchanged.version, config.version);
    let plan = graph::compile(&saved.graph, &unchanged).unwrap();
    assert_ne!(plan.digest, before.digest);
    assert_eq!(plan.steps["native"], "new_branch/native");
    let item = GraphVersion {
        version: unchanged.version + 1,
        graph: saved.graph.clone(),
        layout: saved.layout.clone(),
        plan,
        conversion_destination: None,
    };
    manager
        .publish_graph(&unchanged, &saved, item.clone())
        .unwrap();
    let (published, graphs, _) = manager.graph_state().unwrap();
    assert!(config.providers == published.providers && config.profiles == published.profiles);
    assert_eq!(published.conversation, "alternate");
    assert_eq!(graphs.active, item);
    assert_eq!(graphs.history.len(), 1);
    assert_eq!(graphs.history[0].plan, *before);
    assert_eq!(graphs.history[0].version, 1);
    assert_eq!(
        manager.snapshot().unwrap().graph.as_deref(),
        Some(&item.plan)
    );
}

fn assert_graph_trace(f: &Fixture, turn: &VoiceTurn, requests: usize) {
    let plan = turn.graph().unwrap();
    let model = &turn.deployment.as_ref().unwrap().conversation;
    let events = f.conversation.events.lock().unwrap();
    let mut entries = events.iter().filter(|e| e.turn_id == turn.id);
    let start = entries.find(|e| e.event_type == "turn_started").unwrap();
    assert_eq!(start.payload["graph"]["digest"], plan.digest);
    assert_eq!(start.payload["deployment_version"], model.version);
    assert_eq!(start.payload["model_generation"], json!(model.generation));
    let mut steps = entries.filter(|e| e.event_type == "model_step");
    for index in 1..=requests {
        let step = &steps.next().unwrap().payload;
        assert_eq!(step["model_step"], index);
        assert_eq!(step["node_path"], plan.steps["native"]);
        assert_eq!(step["deployment_version"], model.version);
        assert_eq!(step["model_generation"], json!(model.generation));
        assert_eq!(step["protocol"], model.protocol);
    }
    assert!(steps.next().is_none());
}

const QUERY: &str = "Search memory for fruit.";
const VIDEO: &[u8] = include_bytes!("../../../../tests/fixtures/av-probe.mp4");
const PDF: &[u8] = include_bytes!("../../../../tests/fixtures/native-probe.pdf");

fn assert_user_parts(body: &Value, native: bool) {
    let contents = body["contents"].as_array().unwrap();
    let mut media_count = 0;
    for item in contents {
        let parts = item["parts"].as_array().unwrap();
        if !parts.iter().any(|part| part.get("inlineData").is_some()) {
            continue;
        }
        media_count += 1;
        assert_eq!(item["role"], "user");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["text"], QUERY);
        assert_eq!(parts[1]["inlineData"]["mimeType"], "video/mp4");
        assert!(parts[1].get("videoMetadata").is_none());
        assert_eq!(parts[2]["inlineData"]["mimeType"], "application/pdf");
        // Byte equality includes the synthetic AAC track. Keep bytes out of failures.
        assert!(parts[1]["inlineData"]["data"] == STANDARD.encode(VIDEO));
        assert!(parts[2]["inlineData"]["data"] == STANDARD.encode(PDF));
    }
    assert_eq!(media_count, usize::from(native));
}

async fn set_owner_status(f: &Fixture, status: &str) {
    let db = f.conversation.db.as_ref().unwrap();
    let changed = db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE users SET status=$1 WHERE id=$2 AND status<>$1",
            [status.into(), Uuid::from_u128(42).into()],
        ))
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

async fn run_case(mut f: Fixture, native: bool, revoke: Revocation, publication: Publication) {
    let original = Wire::start(true).await;
    let next = Wire::start(false).await;
    let install = Install::new();
    let graph_update = publication == Publication::Graph;
    let config = install.original(&original, graph_update.then_some(&next));
    let modules = Arc::get_mut(&mut f.modules).unwrap();
    #[cfg(not(feature = "harness-rig"))]
    {
        modules.runner = Arc::new(NeutralRunner);
    }
    modules.deployment = Arc::new(DeploymentManager::new(&config, HashMap::new()).unwrap());
    let gate = Arc::new(HeldReceipt {
        lose_reply: false,
        inner: modules.execution.clone(),
        entered: Default::default(),
        release: Default::default(),
    });
    modules.execution = gate.clone();
    f.policy.tools.max_tool_call_depth = 1;
    let turn = search_turn(&f).await;
    let first = &turn.deployment.as_ref().unwrap().conversation;
    assert_eq!(first.version, 1);
    assert_eq!(first.protocol, "gemini/v1beta/generateContent");
    let old = Arc::downgrade(&first.client);
    let original_plan = turn.graph().unwrap().clone();
    assert_eq!(original_plan.profile, "chat");
    assert_eq!(original_plan.steps["native"], "native");
    assert!(turn.requests("tools"));
    let result = {
        let parts = if native {
            vec![
                NativePart::Text { text: QUERY.into() },
                NativePart::Video {
                    data: STANDARD.encode(VIDEO),
                    start_ms: None,
                    end_ms: None,
                },
                NativePart::Document {
                    start_page: None,
                    end_page: None,
                    data: STANDARD.encode(PDF),
                },
            ]
        } else {
            Vec::new()
        };
        let mut work = std::pin::pin!(with_parts(
            if native {
                Arc::from(parts)
            } else {
                Arc::from([])
            },
            generate(&f, &turn, QUERY)
        ));
        tokio::select! {
            result = &mut work => panic!("receipt was never reached: {:?}", result.err()),
            _ = gate.entered.notified() => (),
        }
        assert_eq!(original.count(), 1);
        assert_eq!(effect_count(&f).await, 1);
        let manager = &f.modules.deployment;
        let status = match publication {
            Publication::Deployment => {
                let mut candidate = install.next(&next).deployment;
                candidate.version = 2;
                manager.publish(1, candidate).unwrap()
            }
            Publication::Graph => {
                publish_alternate(manager, &original_plan);
                let disk = ServerConfig::load(&config.config_path).unwrap().deployment;
                let record = disk.publication.as_ref().unwrap();
                assert_eq!(record.active.version, 2);
                assert_eq!(record.history[0].plan, original_plan);
                assert_eq!(record.active.plan.profile, "alternate");
                assert_eq!(next.count(), 0);
                assert_eq!(original.count(), 1);
                manager.status().unwrap()
            }
        };
        assert_eq!(status.active_version, Some(2));
        assert_eq!(status.committed_version, Some(2));
        let active = f.modules.deployment.snapshot().unwrap();
        assert_eq!(status.generation, Some(active.conversation.generation));
        assert_ne!(first.generation, active.conversation.generation);
        assert_eq!(active.conversation.protocol, "openai/v1/chat/completions");
        assert_eq!(turn.graph(), Some(&original_plan));
        assert_ne!(
            active.graph.as_deref().unwrap().digest,
            original_plan.digest
        );
        assert!(old.upgrade().is_some());
        if revoke == Revocation::Account {
            set_owner_status(&f, "disabled").await;
        } else if revoke == Revocation::Policy {
            let store = f.modules.context.policy_store();
            let mut current = store.current().await.unwrap();
            current.policy.max_memory_chars += 1;
            store
                .replace(current.version, current.policy)
                .await
                .unwrap();
        }
        gate.release.notify_one();
        work.await
    };
    assert_eq!(next.count(), 0);
    assert_eq!(effect_count(&f).await, 1);
    let db = f.conversation.db.as_ref().unwrap();
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT request_id,invocation_key FROM execution_effects",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<Uuid>("", "request_id").unwrap(), turn.id);
    assert_eq!(
        row.try_get::<String>("", "invocation_key").unwrap(),
        "tool:0"
    );
    let count = original.count();
    if graph_update {
        assert_eq!(turn.graph(), Some(&original_plan));
        assert_graph_trace(&f, &turn, count);
    }
    {
        let requests = original.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|(path, _)| path
                    == "/v1beta/models/gemini-3-flash-preview:streamGenerateContent")
        );
        assert!(requests[0].1["tools"].is_array());
        for (_, body) in requests.iter() {
            assert_user_parts(body, native);
        }
    }
    if revoke != Revocation::None {
        let Err(error) = result else {
            panic!("revoked context released an answer")
        };
        use crate::modules::memory::context::ContextError;
        match (revoke, error.downcast_ref::<ContextError>()) {
            (Revocation::Account, Some(ContextError::Revoked(reason))) => {
                assert_eq!(reason, "owner is not active");
            }
            (Revocation::Policy, Some(ContextError::PolicyChanged)) => {}
            _ => panic!("unexpected rejection reason: {error}"),
        }
        assert_eq!(count, 1);
        assert!(turn.response_id.get().is_none());
        assert!(
            !f.conversation
                .persisted_history()
                .await
                .iter()
                .any(|m| m.role == "assistant")
        );
        assert!(f.output.texts.lock().unwrap().is_empty());
        assert!(f.output.audio.lock().unwrap().is_empty());
    } else {
        assert_eq!(result.unwrap().text, "original");
        assert_eq!(count, 2);
        let summary = &original.requests.lock().unwrap()[1].1;
        let contents = summary["contents"].as_array().unwrap();
        let parts = || contents.iter().flat_map(|m| m["parts"].as_array().unwrap());
        let ask = parts().find(|p| p.get("functionCall").is_some()).unwrap();
        let response = parts().find_map(|p| p.get("functionResponse")).unwrap();
        assert_eq!(ask["thoughtSignature"], "c2ln");
        assert_eq!(response["id"], ask["functionCall"]["id"].as_str().unwrap());
        assert_eq!(response["name"], "memory_search");
        assert_eq!(
            summary["toolConfig"]["functionCallingConfig"]["mode"],
            "NONE"
        );
    }
    drop(turn);
    assert!(old.upgrade().is_none());
    if revoke == Revocation::Account {
        // The account stays disabled through termination and collection of A.
        // Only a separately authorized new admission is allowed to reach B.
        set_owner_status(&f, "active").await;
    }
    let new_turn = search_turn(&f).await;
    let second = &new_turn.deployment.as_ref().unwrap().conversation;
    assert_eq!(second.version, 2);
    assert_eq!(
        second.generation,
        f.modules
            .deployment
            .snapshot()
            .unwrap()
            .conversation
            .generation
    );
    let reply = generate(&f, &new_turn, QUERY).await.unwrap();
    assert_eq!(reply.text, "new");
    assert_eq!(next.count(), 1);
    if graph_update {
        let plan = new_turn.graph().unwrap();
        assert_eq!(plan.profile, "alternate");
        assert_eq!(plan.steps["native"], "new_branch/native");
        assert!(plan.scope.is_empty());
        assert!(second.supports_tools(false));
        assert_graph_trace(&f, &new_turn, 1);
    }
    {
        let requests = next.requests.lock().unwrap();
        assert_eq!(requests[0].0, "/v1/chat/completions");
        assert_eq!(requests[0].1["model"], "new");
        assert!(
            requests[0].1["tools"]
                .as_array()
                .is_none_or(|tools| tools.is_empty())
        );
    }
    assert_eq!(original.count(), count);
    assert_eq!(effect_count(&f).await, 1);
    eprintln!(
        "publication={publication:?} native={native} revoked={revoke:?} v1_requests={count} v2_requests=1 old_released=true effect_keys=1"
    );
}

/// Simulate losing a tool acknowledgement after its real transaction and
/// before the host resumes. A newer publication cannot recover by replaying.
#[tokio::test]
async fn p1_08_autoflow_held_tool_and_missing_receipt_keep_original_binding() {
    for lose_reply in [false, true] {
        with_search_fixture(move |mut f,_| async move {
            let original = Wire::start(true).await;
            let next = Wire::start(false).await;
            let install = Install::new();
            let mut cfg = install.original(&original,Some(&next));
            cfg.deployment.autoflow.enabled = vec!["chat".into(), "alternate".into()];
            // The deployment publisher compare-and-swaps the same record as
            // the in-memory snapshot, including the published candidate list.
            let path=&cfg.config_path;
            let mut data=std::fs::read_to_string(path).unwrap();
            data.push_str(r#"
[deployment.autoflow]
enabled=["chat","alternate"]
"#);
            std::fs::write(path,data).unwrap();
            let modules = Arc::get_mut(&mut f.modules).unwrap();
            #[cfg(not(feature="harness-rig"))]
            {modules.runner=Arc::new(NeutralRunner);}
            modules.deployment=Arc::new(DeploymentManager::new(&cfg,HashMap::new()).unwrap());
            let gate=Arc::new(HeldReceipt {lose_reply,inner:modules.execution.clone(),entered:Default::default(),release:Default::default()});
            modules.execution=gate.clone();
            f.policy.tools.max_tool_call_depth=1;
            let mut turn=search_turn(&f).await;
            let demand = crate::deployment::TurnDemand {
                parts: vec![crate::deployment::PartKind::Text],
                tools:true,session:"fixture".into(),..Default::default()
            };
            let snapshot=turn.deployment.take().unwrap();
            turn.deployment=Some(snapshot.select_turn(&demand,tokio::time::Instant::now()).unwrap());
            let before=turn.deployment.as_ref().unwrap().decision.as_ref().unwrap();
            assert_eq!(before.selected,"chat");
            let mut work=std::pin::pin!(generate(&f,&turn,QUERY));
            tokio::select! {
                result=&mut work=>panic!("tool did not run: {:?}",result.err()),
                _=gate.entered.notified()=>{}
            }
            assert_eq!(original.count(),1);
            assert_eq!(effect_count(&f).await,1);
            let mut updated=cfg.deployment.clone();
            updated.version=2;
            updated.autoflow.preferred=Some("alternate".into());
            f.modules.deployment.publish(1,updated).unwrap();
            let later=f.modules.deployment.snapshot().unwrap().select_turn(&demand,tokio::time::Instant::now()).unwrap();
            assert_eq!(later.conversation.profile,"alternate");
            gate.release.notify_one();
            let answer=work.await.unwrap();
            if lose_reply {
                assert!(answer.text.contains("could not verify"));
            } else {
                assert_eq!(answer.text,"original");
            }
            let physical=if lose_reply {1} else {2};
            assert_eq!(original.count(),physical);
            assert_eq!(next.count(),0);
            assert_graph_trace(&f,&turn,physical);
            let db=f.conversation.db.as_ref().unwrap();
            let row=db.query_one(Statement::from_string(DatabaseBackend::Postgres,
                "SELECT count(*) AS n FROM execution_effects WHERE invocation_key='tool:0' AND status='succeeded'")).await.unwrap().unwrap();
            assert_eq!(row.try_get::<i64>("","n").unwrap(),1);
            assert_eq!(effect_count(&f).await,1);
            eprintln!("P1-08 version=1->2 missing_receipt={lose_reply} original={physical} replacement=0 ledger_key=tool:0 effects=1");
        }).await;
    }
}
