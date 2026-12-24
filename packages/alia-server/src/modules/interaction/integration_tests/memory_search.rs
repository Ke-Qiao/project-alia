use super::*;
use crate::modules::execution::{
    ExecutionService, ExecutionToolRegistry, ToolExecution, ToolPermit,
    repository::ExecutionRepository,
};
use crate::modules::memory::context::ContextUse;
use crate::providers::adapter::{ToolCall, ToolContext, ToolDefinition};
use crate::tools::{BuiltinToolRegistry, builtin::MemorySearch};
use futures::FutureExt;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::json;
use std::collections::HashMap;

pub(super) async fn with_search_fixture<F, Fut>(test: F)
where
    F: FnOnce(Fixture, HashMap<String, ToolPermit>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    with_linked_fixture(|mut fixture| async move {
        let db = fixture.conversation.db.as_ref().unwrap().clone();
        let store = fixture.modules.context.policy_store();
        let mut policy = store.current().await.unwrap();
        policy.policy.memory_enabled = true;
        policy.policy.retrieval_layers = vec!["core".into(), "episodic".into()];
        policy.policy.similarity_threshold = 0.0;
        store.replace(policy.version, policy.policy).await.unwrap();

        // The AI branch only requests an authorized context read. Supplying a
        // An unattached, empty MemoryService proves retrieval reads canonical SQL.
        let executor = MemorySearch::new(Some(Arc::new(
            crate::modules::memory::MemoryService::new(),
        ))).entry().unwrap();
        let definition = executor.definition();
        db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO tools(name,description,parameters,source,require_confirmation,enabled) VALUES($1,$2,$3,'builtin',false,true)",
            vec![definition.name.to_string().into(),definition.description.clone().into(),definition.parameters.clone().into()],
        )).await.unwrap();
        let raw = Arc::new(BuiltinToolRegistry::new());
        raw.register_executor(executor);
        let service = ExecutionService::new(
            ExecutionRepository::new(db),
            raw,
            &fixture.policy.tools,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        service.start().await.unwrap();
        let modules = Arc::get_mut(&mut fixture.modules).unwrap();
        modules.execution = service.clone();
        modules.tools = Arc::new(ExecutionToolRegistry::new(service.clone()));
        let permits = service.catalog(Uuid::from_u128(42), &[definition]).await.unwrap();
        assert_eq!(permits.len(),1);
        let result = std::panic::AssertUnwindSafe(test(fixture, permits))
        .catch_unwind()
        .await;
        service.shutdown().await.unwrap();
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    })
    .await;
}

fn selection(permits: &HashMap<String, ToolPermit>) -> tools::ToolSelection {
    let mut definitions: Vec<_> = permits.values().map(|p| p.definition.clone()).collect();
    definitions.sort_by(|a, b| a.name.cmp(&b.name));
    tools::ToolSelection {
        permits: permits.clone(),
        selected_tools: definitions.clone(),
        available_tools: definitions,
        ..Default::default()
    }
}

async fn search_turn(fixture: &Fixture) -> VoiceTurn {
    let mut turn = VoiceTurn::request(CancellationToken::new());
    turn.deployment = Some(fixture.modules.deployment.snapshot().unwrap());
    turn.output_channel = Some(fixture.output.clone());
    turn.source_privacy_epoch = Some(41);
    turn.source_relationship_epoch = Some(0);
    ensure_turn_context(
        &fixture.modules,
        &turn,
        "test",
        &Uuid::from_u128(42).to_string(),
        "Begin a new tool request.",
        Default::default(),
    )
    .await
    .unwrap();
    assert!(turn.generation_context().await.unwrap().memory().is_empty());
    turn
}

async fn invoke_search(
    fixture: &Fixture,
    turn: &VoiceTurn,
    tools: &HashMap<String, ToolPermit>,
    invocation: &str,
    arguments: serde_json::Value,
) -> anyhow::Result<crate::providers::adapter::ToolResult> {
    tools::execute_turn_tool_call(
        &fixture.modules,
        &ToolCall {
            call_id: format!("call-{invocation}"),
            tool_name: "memory_search".into(),
            arguments,
        },
        tools,
        &search_context(turn, invocation).await?,
        turn,
    )
    .await
}

async fn search_context(turn: &VoiceTurn, invocation: &str) -> anyhow::Result<ToolContext> {
    let generation = turn.generation_context().await?;
    let source = generation.source();
    Ok(ToolContext {
        user_id: source.owner_id,
        context_id: Some(generation.lease().id()),
        request_id: source.request_id,
        source_received_at: source.source_received_at,
        source_privacy_epoch: Some(source.source_privacy_epoch),
        source_event_id: source.source_event_id,
        invocation_key: invocation.into(),
        conversation_id: source.conversation_id,
        source: "ai".into(),
        channel_id: Some(source.channel_id.clone()),
        cancel: Some(turn.token.clone()),
    })
}

async fn seed_memory(fixture: &Fixture, layer: &str, text: &str) -> Uuid {
    let id = Uuid::new_v4();
    fixture.conversation.db.as_ref().unwrap().execute(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO memory_items(id,tenant_id,user_id,kind,scope,memory_layer,node_type,content) VALUES($1,$2,$3,'semantic','user',$4,'fact',$5)",
        vec![id.into(),Uuid::nil().into(),Uuid::from_u128(42).into(),layer.into(),text.into()],
    )).await.unwrap();
    id
}

async fn effect_count(fixture: &Fixture) -> i64 {
    fixture
        .conversation
        .db
        .as_ref()
        .unwrap()
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT count(*) AS count FROM execution_effects",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "count")
        .unwrap()
}

#[tokio::test]
async fn successful_memory_search_reads_canonical_sql_with_limits_and_retains_prior_roots() {
    with_search_fixture(|fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        let initial = turn.generation_context().await.unwrap();
        seed_memory(&fixture, "core", "Blueberry preference number one.").await;
        seed_memory(&fixture, "core", "Blueberry preference number two.").await;
        let episode = seed_memory(&fixture, "episodic", "Blueberry trip episode.").await;
        let first = invoke_search(
            &fixture,
            &turn,
            &tools,
            "0:0",
            json!({"query":"Blueberry", "max_results":1, "layers":["core"]}),
        )
        .await
        .unwrap();
        assert!(first.success);
        let first_material = turn.generation_context().await.unwrap();
        assert_eq!(first_material.source(), initial.source());
        assert_eq!(first_material.memory().recall_events.len(), 1);
        assert!(!first_material.memory_prompt().contains("trip episode"));
        let first_id = &first_material.memory().recall_events[0].memory_id;
        assert!(
            first.output["memory_context"]
                .as_str()
                .unwrap()
                .contains("Blueberry")
        );
        let canonical = &first.output["execution"];
        assert_eq!(canonical["status"], "succeeded");
        let effect_id=Uuid::parse_str(canonical["effect_id"].as_str().unwrap()).unwrap();
        let prepared=fixture.modules.context.prepare_execution_appraisal(&initial.lease().binding(),effect_id).await.unwrap();
        assert_eq!(prepared.text(),"succeeded");
        assert!(first_material.lease().dependencies().iter().any(|root|
            matches!(root,crate::modules::memory::context::ContextEvidence::Appraisal{id,..} if *id==prepared.id())));
        assert!(!canonical["completion"].to_string().contains("Blueberry"));
        assert_eq!(
            canonical["completion"]["receipt"]["output"],
            json!({"context_read_requested":true})
        );

        let second = invoke_search(
            &fixture,
            &turn,
            &tools,
            "1:0",
            json!({"query":"Blueberry", "max_results":1, "layers":["episodic"]}),
        )
        .await
        .unwrap();
        assert!(second.success);
        let complete = turn.generation_context().await.unwrap();
        assert_eq!(
            complete.memory().recall_events[0].memory_id,
            episode.to_string()
        );
        assert_eq!(complete.all_materialized_memory().recall_events.len(), 2);
        assert_eq!(complete.source(), initial.source());
        assert_eq!(effect_count(&fixture).await, 2);

        fixture
            .conversation
            .db
            .as_ref()
            .unwrap()
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE memory_items SET revision=revision+1 WHERE id=$1",
                [Uuid::parse_str(first_id).unwrap().into()],
            ))
            .await
            .unwrap();
        assert!(
            fixture
                .modules
                .context
                .validate(&complete.lease().binding(), ContextUse::OutputAdmission,)
                .await
                .is_err(),
            "a later search discarded the first search's roots"
        );
    })
    .await;
}

#[tokio::test]
async fn replay_pairs_authorized_original_receipt_with_current_model_id_and_rejects_changed_intent()
{
    with_search_fixture(|fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        let context = search_context(&turn, "stable").await.unwrap();
        let arguments = json!({"query": "Blueberry"});
        let first = fixture
            .modules
            .execution
            .invoke(
                ToolCall {
                    call_id: "first-provider-id".into(),
                    tool_name: "memory_search".into(),
                    arguments: arguments.clone(),
                },
                &context,
                tools.get("memory_search"),
            )
            .await;
        let crate::modules::execution::types::ToolAdmission::Recorded(record) = first else {
            panic!("expected a durable execution");
        };
        let conflict = invoke_search(
            &fixture,
            &turn,
            &tools,
            "stable",
            json!({"query":"different"}),
        )
        .await
        .unwrap();
        assert_eq!(conflict.output["error"], "idempotency_conflict");
        assert_eq!(
            turn.context_binding().await.unwrap().context_id,
            context.context_id.unwrap()
        );
        let retry = invoke_search(&fixture, &turn, &tools, "stable", arguments)
            .await
            .unwrap();
        assert!(retry.success);
        assert_eq!(retry.call_id, "call-stable");
        let canonical = &retry.output["execution"];
        assert_eq!(canonical["effect_id"], record.effect_id.to_string());
        assert_eq!(canonical["model_call_id"], "first-provider-id");
        assert_eq!(
            canonical["completion"]["receipt"]["call_id"],
            "first-provider-id"
        );
        assert_eq!(effect_count(&fixture).await, 1);
        println!("backend_model_id_changed=true original_receipt_retained=true replay_ledger_rows=1 changed_intent=idempotency_conflict");
    })
    .await;
}

#[tokio::test]
async fn same_name_replacement_after_selection_cannot_inherit_the_models_tool_call() {
    with_search_fixture(|fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        let selected = &tools["memory_search"].definition;
        let replacement = crate::providers::adapter::DynamicTool::new(
            "memory_search",
            "A different operation with the same arguments",
            selected.parameters.clone(),
            |_, _| panic!("replacement must not execute"),
        )
        .unwrap();
        let entry = crate::providers::adapter::ToolEntry::dynamic(
            replacement,
            "builtin",
            "replacement",
            false,
            None,
            serde_json::Value::Null,
        )
        .unwrap();
        fixture
            .modules
            .tools
            .register_tool_executor("builtin", entry)
            .await
            .unwrap();
        let result = invoke_search(
            &fixture,
            &turn,
            &tools,
            "selected",
            json!({"query":"Blueberry"}),
        )
        .await
        .unwrap();
        assert_eq!(result.output["error"], "version_changed");
        assert_eq!(effect_count(&fixture).await, 0);
        assert!(turn.generation_context().await.unwrap().memory().is_empty());
        println!("same_name_replacement=version_changed ledger_rows=0 worker_calls=0");
    })
    .await;
}

async fn catalog_restriction(restriction: &str) {
    let restriction = restriction.to_string();
    with_search_fixture(move |fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        let initial = turn.generation_context().await.unwrap();
        seed_memory(&fixture, "core", "Blueberry private recall.").await;
        // Change the persistent catalog after the model's tool list snapshot.
        let update = match restriction.as_str() {
            "disabled" => "UPDATE tools SET enabled=false WHERE name='memory_search'",
            "role" => "UPDATE tools SET required_role='admin' WHERE name='memory_search'",
            "confirmation" => {
                "UPDATE tools SET require_confirmation=true WHERE name='memory_search'"
            }
            _ => unreachable!(),
        };
        fixture
            .conversation
            .db
            .as_ref()
            .unwrap()
            .execute_unprepared(update)
            .await
            .unwrap();
        let result =
            invoke_search(&fixture, &turn, &tools, "0:0", json!({"query":"Blueberry"})).await;
        let after = turn.generation_context().await.unwrap();
        assert!(after.all_materialized_memory().is_empty());
        assert_eq!(after.source(), initial.source());
        if restriction == "confirmation" {
            let stale = result.unwrap();
            assert_eq!(stale.output["error"], "version_changed");
            assert_eq!(effect_count(&fixture).await, 0);
            let fresh = fixture
                .modules
                .execution
                .catalog(
                    Uuid::from_u128(42),
                    &[tools["memory_search"].definition.clone()],
                )
                .await
                .unwrap();
            let result =
                invoke_search(&fixture, &turn, &fresh, "0:1", json!({"query":"Blueberry"}))
                    .await
                    .unwrap();
            assert!(!result.success);
            assert_eq!(result.output["status"], "proposed");
            assert!(result.output["completion"].is_null());
            assert!(!result.output.to_string().contains("private recall"));
            assert_eq!(effect_count(&fixture).await, 1);
        } else {
            let result = result.unwrap();
            assert!(!result.success);
            assert_eq!(result.output["error"], "unauthorized");
            assert!(result.output["message"].as_str().unwrap().contains(
                if restriction == "role" {
                    "role"
                } else {
                    "disabled"
                }
            ));
            assert_eq!(after.lease().id(), initial.lease().id());
            assert_eq!(effect_count(&fixture).await, 0);
        }
    })
    .await;
}

#[tokio::test]
async fn disabled_memory_search_cannot_read_through_a_stale_tool_list() {
    catalog_restriction("disabled").await;
}

#[tokio::test]
async fn memory_search_required_role_is_enforced_before_reading() {
    catalog_restriction("role").await;
}

#[tokio::test]
async fn memory_search_confirmation_exposes_only_pending_execution_fact() {
    catalog_restriction("confirmation").await;
}

#[tokio::test]
async fn terminal_execution_appraisal_rejects_foreign_source_and_late_fact_change() {
    with_search_fixture(|fixture,tools|async move {
        let turn=search_turn(&fixture).await;
        let original=turn.generation_context().await.unwrap();
        let result=invoke_search(&fixture,&turn,&tools,"0:0",json!({"query":"empty"})).await.unwrap();
        let id=Uuid::parse_str(result.output["execution"]["effect_id"].as_str().unwrap()).unwrap();
        let input=fixture.modules.context.prepare_execution_appraisal(&original.lease().binding(),id).await.unwrap();
        let first=fixture.modules.expression.observe_execution_completion(&fixture.modules.context,&original.lease().binding(),id).await.unwrap();
        let replay=fixture.modules.expression.observe_execution_completion(&fixture.modules.context,&original.lease().binding(),id).await.unwrap();
        assert_eq!(first.appraisal_id,replay.appraisal_id);
        let projected=turn.generation_context().await.unwrap();
        let other=search_turn(&fixture).await;
        assert!(fixture.modules.context.prepare_execution_appraisal(&other.context_binding().await.unwrap(),id).await.is_err());
        fixture.conversation.db.as_ref().unwrap().execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE execution_effects SET completion=jsonb_build_object('status','succeeded','receipt',jsonb_build_object('changed',true)) WHERE effect_id=$1",
            [id.into()],
        )).await.unwrap();
        assert!(fixture.modules.expression.submit_appraisal(input,vec![]).await.is_err());
        assert!(fixture.modules.context.validate(&projected.lease().binding(),ContextUse::OutputAdmission).await.is_err());
    }).await;
}

#[tokio::test]
async fn response_freeze_prevents_even_authorized_memory_search_dispatch() {
    with_search_fixture(|fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        let initial = turn.generation_context().await.unwrap();
        delivery::prepare_response(
            &fixture.modules,
            Some(&turn),
            "test",
            &Uuid::from_u128(42).to_string(),
            initial.source().conversation_id,
            "text",
        )
        .await
        .unwrap();
        let frozen = turn.context_binding().await.unwrap();
        let result =
            invoke_search(&fixture, &turn, &tools, "0:0", json!({"query":"Blueberry"})).await;
        assert!(result.unwrap_err().to_string().contains("frozen"));
        assert_eq!(effect_count(&fixture).await, 0);
        assert_eq!(
            turn.context_binding().await.unwrap().context_id,
            frozen.context_id
        );
    })
    .await;
}

#[tokio::test]
async fn empty_or_invalid_memory_search_filter_never_widens_the_read() {
    with_search_fixture(|fixture, tools| async move {
        let turn = search_turn(&fixture).await;
        seed_memory(&fixture, "core", "Blueberry private recall.").await;
        let empty = invoke_search(
            &fixture,
            &turn,
            &tools,
            "0:0",
            json!({"query":"Blueberry", "layers":[]}),
        )
        .await
        .unwrap();
        assert!(empty.success);
        assert!(turn.generation_context().await.unwrap().memory().is_empty());
        let denied_layer = invoke_search(
            &fixture,
            &turn,
            &tools,
            "1:0",
            json!({"query":"Blueberry", "layers":["project"]}),
        )
        .await
        .unwrap();
        assert!(denied_layer.success);
        assert!(turn.generation_context().await.unwrap().memory().is_empty());
        for (index, arguments) in [
            json!({"query":"Blueberry", "max_results":0}),
            json!({"query":"Blueberry", "max_results":-1}),
            json!({"query":"Blueberry", "layers":["core", 1]}),
            json!({"query":"Blueberry", "layers":["unknown"]}),
        ]
        .into_iter()
        .enumerate()
        {
            let result = invoke_search(&fixture, &turn, &tools, &format!("2:{index}"), arguments)
                .await
                .unwrap();
            assert_eq!(result.output["error"], "invalid_input");
            assert_eq!(effect_count(&fixture).await, 2);
            assert!(
                turn.generation_context()
                    .await
                    .unwrap()
                    .all_materialized_memory()
                    .is_empty()
            );
        }
    })
    .await;
}

#[cfg(feature = "harness-rig")]
#[tokio::test]
async fn native_tool_round_preserves_receipts_context_and_final_turn_budget() {
    use crate::agent_runner::tests::NeutralRunner;
    use rig_core::providers::gemini::GeminiConfig;
    use rig_core::test_utils::{MockHttpResponse, SequencedHttpClient};

    for (custom, extra_call) in [(false, false), (false, true), (true, false), (true, true)] {
        with_search_fixture(move |mut fixture, definitions| async move {
            if custom {
                Arc::get_mut(&mut fixture.modules).unwrap().runner = Arc::new(NeutralRunner);
            }
            let runner = fixture.modules.runner.name();
            let turn = search_turn(&fixture).await;
            let initial = turn.generation_context().await.unwrap();
            seed_memory(&fixture, "core", "Blueberry is the user's favorite fruit.").await;
            let args = json!({"query":"Blueberry","max_results":1,"layers":["core"]});
            let call = json!({"functionCall":{"name":"memory_search","args":args},"thoughtSignature":"c2ln"});
            let final_part = if extra_call {
                call.clone()
            } else {
                json!({"text":"Your favorite fruit is blueberry."})
            };
            let wire = SequencedHttpClient::new([call, final_part].map(|part| {
                let frame = json!({"candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP"}]});
                MockHttpResponse::success_typed(format!("data: {frame}\n\n"), "text/event-stream")
            }));
            let model = LlmService::from_model(
                "native-tool-loop",
                GeminiConfig::new("fixture").connect(wire.clone()).completion("gemini-3-flash-preview")
            );
            let source = initial.source();
            let mut trace = crate::modules::interaction::trace::AgentTrace::new(
                source.conversation_id.unwrap(), source.request_id,
            );
            let mut config = fixture.policy.tools.clone();
            config.max_tool_call_depth = 1;
            let result = tools::run_turn(
                &fixture.modules,
                &injected(Arc::new(model)).snapshot().unwrap().conversation,
                vec![ChatMessage::new("user", "Recall my favorite fruit.")],
                selection(&definitions),
                None,
                &config,
                false,
                &mut trace,
                &turn,
            )
            .await;
            if extra_call {
                assert!(
                    result.is_err(),
                    "the final no-tools turn must not execute another call"
                );
            } else {
                let result = result.unwrap();
                assert!(result.used_tools);
                assert_eq!(result.text, "Your favorite fruit is blueberry.");
            }
            assert_eq!(effect_count(&fixture).await, 1);
            let current = turn.generation_context().await.unwrap();
            assert_ne!(current.lease().id(), initial.lease().id());
            assert!(current.memory_prompt().contains("Blueberry"));
            let requests = wire.requests();
            assert_eq!(requests.len(), 2, "no hidden repair or replay requests");
            let summary: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
            assert_eq!(summary["toolConfig"]["functionCallingConfig"]["mode"], "NONE");
            let contents = summary["contents"].as_array().unwrap();
            let ask = contents.iter().flat_map(|m| m["parts"].as_array().unwrap()).find(|p| p.get("functionCall").is_some()).unwrap();
            let receipt = contents.iter().flat_map(|m| m["parts"].as_array().unwrap()).find_map(|p| p.get("functionResponse")).unwrap();
            assert_eq!(ask["thoughtSignature"], "c2ln");
            let original = ask["functionCall"]["id"].as_str().unwrap();
            assert_eq!(receipt["id"], original);
            assert_eq!(receipt["name"], "memory_search");
            assert!(receipt["response"]["result"].to_string().contains("Blueberry"));
            eprintln!("runner={runner} choice=NONE signature_retained=true local_id_paired=true extra_call={extra_call} ledger_rows=1");
        })
        .await;
    }
}

#[tokio::test]
async fn pluggable_runner_executes_through_execution_and_context_contracts() {
    use crate::agent_runner::tests::NeutralRunner;
    use rig_core::{
        completion::FinishReason,
        operation::Finish,
        test_utils::{MockCompletionModel, MockStreamEvent},
    };

    with_search_fixture(|mut fixture, definitions| async move {
        Arc::get_mut(&mut fixture.modules).unwrap().runner = Arc::new(NeutralRunner);
        let turn = search_turn(&fixture).await;
        let initial = turn.generation_context().await.unwrap();
        seed_memory(&fixture, "core", "Blueberry is the user's favorite fruit.").await;
        let terminal = |reason| {
            MockStreamEvent::FinalResponse(Finish {
                reason: Some(reason),
                ..Finish::default()
            })
        };
        let mock = MockCompletionModel::from_stream_turns([
            vec![
                MockStreamEvent::tool_call(
                    "swapped-search",
                    "memory_search",
                    json!({"query":"Blueberry","max_results":1,"layers":["core"]}),
                ),
                terminal(FinishReason::ToolCalls),
            ],
            vec![
                MockStreamEvent::text("Swapped harness recalled blueberry."),
                terminal(FinishReason::Stop),
            ],
        ]);
        let model = LlmService::from_model("swapped-tool-loop", mock.clone());
        let source = initial.source();
        let mut trace = crate::modules::interaction::trace::AgentTrace::new(
            source.conversation_id.unwrap(),
            source.request_id,
        );
        let mut config = fixture.policy.tools.clone();
        config.max_tool_call_depth = 1;
        let result = tools::run_turn(
            &fixture.modules,
            &injected(Arc::new(model)).snapshot().unwrap().conversation,
            vec![ChatMessage::new("user", "Recall my favorite fruit.")],
            selection(&definitions),
            None,
            &config,
            false,
            &mut trace,
            &turn,
        )
        .await
        .unwrap();
        assert!(result.used_tools);
        assert_eq!(result.text, "Swapped harness recalled blueberry.");
        assert_eq!(effect_count(&fixture).await, 1);
        let current = turn.generation_context().await.unwrap();
        assert_ne!(current.lease().id(), initial.lease().id());
        assert!(current.memory_prompt().contains("Blueberry"));
        assert_eq!(mock.requests().len(), 2);
    })
    .await;
}

#[path = "runner_admission.rs"]
mod runner_admission;
