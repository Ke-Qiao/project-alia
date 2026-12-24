//! P2-05. Local MCP, real execution worker and PostgreSQL, local Gemini HTTP.
use super::*;
use crate::{
    config::{GeminiProviderSection, LlmProfileSection, LlmProviderProfileRef},
    modules::execution::{
        receipt_test_png,
        types::{MAX_RECEIPT_BYTES, ToolAdmission},
    },
    providers::adapter::{DynamicTool, ToolEntry, ToolResult},
    tools::mcp::tests::Fixture as Mcp,
};
use axum::{Json, Router, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::sync::atomic::AtomicUsize;

async fn register(f: &Fixture, entry: Arc<ToolEntry>) -> HashMap<String, ToolPermit> {
    let def = entry.definition();
    f.modules
        .tools
        .register_tool_executor(&def.source, entry)
        .await
        .unwrap();
    f.conversation
        .db
        .as_ref()
        .unwrap()
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO tools(name,description,parameters,source,require_confirmation,enabled)
         VALUES($1,$2,$3,$4,false,true)",
            vec![
                def.name.clone().into(),
                def.description.clone().into(),
                def.parameters.clone().into(),
                def.source.clone().into(),
            ],
        ))
        .await
        .unwrap();
    let permits = f
        .modules
        .execution
        .catalog(Uuid::from_u128(42), &[def])
        .await
        .unwrap();
    assert_eq!(permits.len(), 1);
    permits
}

/// Deliver the results in reverse order. Only the protocol's original IDs may
/// restore their associations. No media bytes can be retained by the runner.
struct Reversed;
impl ModuleLifecycle for Reversed {
    fn name(&self) -> &'static str {
        "reverse-receipts"
    }
}
#[async_trait]
impl AgentRunner for Reversed {
    async fn run(
        &self,
        input: RunnerInput,
        host: &mut InteractionTurnHost<'_>,
    ) -> anyhow::Result<String> {
        let mut messages = RunnerMessage::from_chat_messages(&input.messages)?;
        let first = host
            .call_model(ModelTurnRequest {
                messages: messages.clone(),
                tools: input.tools.clone(),
                tool_choice: None,
            })
            .await?
            .unwrap();
        assert_eq!(first.calls.len(), 4);
        let mut results = vec![];
        for call in first.calls {
            let receipt = host.execute_tool_call(call).await?.unwrap();
            assert!(receipt.result().presentation.is_none());
            assert!(!receipt.result().output.to_string().contains("iVBOR"));
            results.push(receipt);
        }
        results.reverse();
        messages.push(RunnerMessage::Assistant {
            text: first.response.text,
            tool_calls: first.response.tool_calls,
            continuity: first.response.continuity,
        });
        messages.push(RunnerMessage::ToolResults(results));
        let next = host
            .call_model(ModelTurnRequest {
                messages,
                tools: input.tools,
                tool_choice: Some(ToolChoice::None),
            })
            .await?
            .unwrap();
        Ok(next.response.text)
    }
}

struct Wire {
    llm: Arc<LlmService>,
    sent: Arc<Mutex<Vec<Value>>>,
    listener: tokio::task::JoinHandle<()>,
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.listener.abort();
    }
}
impl Wire {
    async fn start(name: String) -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = GeminiProviderSection {
            base_url: format!("http://{}/v1beta", socket.local_addr().unwrap()),
            ..Default::default()
        };
        let profile:LlmProfileSection = serde_json::from_value(json!({
            "provider":"local","model":"gemini-3-flash-preview","combinations":["text","text_tools","tool_images"]
        })).unwrap();
        let llm = Arc::new(
            LlmService::from_profile(
                "receipt",
                &profile,
                LlmProviderProfileRef::Gemini(&provider),
            )
            .unwrap(),
        );
        let sent = Arc::new(Mutex::new(vec![]));
        let captured = sent.clone();
        let app = Router::new().fallback(post(move |Json(body):Json<Value>| {
            let name = name.clone();
            let captured = captured.clone();
            async move {
                let first = {
                    let mut requests = captured.lock().unwrap();
                    requests.push(body);
                    requests.len()==1
                };
                let parts = if first {
                    let mut calls = ["rich","foreign","oversized","rich"].iter().enumerate().map(|(i,text)|json!({
                        "functionCall":{"id":format!("call-{i}"),"name":name,"args":{"text":text}}
                    })).collect::<Vec<_>>();
                    calls[0]["thoughtSignature"] = json!("c2ln");
                    calls
                } else { vec![json!({"text":"complete"})] };
                let frame = json!({"candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP"}]});
                ([("Content-Type","text/event-stream")],format!("data: {frame}\n\n"))
            }
        }));
        let listener = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            llm,
            sent,
            listener,
        }
    }

    fn verify(&self, name: &str, image: &str) {
        let sent = self.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let contents = sent[1]["contents"].as_array().unwrap();
        let parts = contents.iter().flat_map(|m| m["parts"].as_array().unwrap());
        let calls = parts
            .clone()
            .filter(|p| p.get("functionCall").is_some())
            .collect::<Vec<_>>();
        let responses = parts
            .filter_map(|p| p.get("functionResponse"))
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0]["thoughtSignature"], "c2ln");
        assert_eq!(responses.len(), 4);
        for (index, response) in responses.into_iter().enumerate() {
            assert_eq!(response["id"], format!("call-{index}"));
            assert_eq!(response["id"], calls[index]["functionCall"]["id"]);
            assert_eq!(response["name"], name);
            assert!(!response["response"].to_string().contains("iVBOR"));
            if index == 0 {
                let result = &response["response"]["result"];
                assert_eq!(result[0]["status"], "succeeded");
                assert_eq!(result[0]["model_call_id"], "call-0");
                assert_eq!(
                    result[0]["completion"]["receipt"]["part_order"],
                    json!(["json", "text", "image", "text"])
                );
                assert_eq!(result[1]["value"], "rich");
                assert_eq!(result[2], "caption");
                assert_eq!(result[3], "after");
                assert_eq!(response["parts"].as_array().unwrap().len(), 1);
                assert_eq!(response["parts"][0]["inlineData"]["mimeType"], "image/png");
                assert!(response["parts"][0]["inlineData"]["data"] == image);
            } else {
                assert!(response.get("parts").is_none());
                let result = &response["response"]["result"];
                match index {
                    1 => assert_eq!(result[1]["presentation"]["parts"][0]["type"], "image"),
                    2 => assert_eq!(
                        result["completion"]["receipt"]["presentation_status"],
                        "metadata_too_large"
                    ),
                    3 => assert_eq!(
                        result["completion"]["receipt"]["presentation_status"],
                        "original_call_only"
                    ),
                    _ => unreachable!(),
                }
            }
        }
        assert_eq!(sent[1].to_string().matches(image).count(), 1);
    }
}

#[tokio::test]
async fn p2_05_mcp_to_gemini_in_original_order_with_one_native_image_and_no_replay() {
    with_search_fixture(|mut f,_| async move {
        let image = receipt_test_png(96*1024);
        let encoded = STANDARD.encode(&image);
        let remote=Mcp::with_image(Uuid::from_u128(42),encoded.clone()).await;
        let permits=register(&f,remote.entry().await).await;
        let (name,permit)=permits.iter().next().unwrap();
        let wire=Wire::start(name.clone()).await;
        let modules=Arc::get_mut(&mut f.modules).unwrap();
        modules.runner=Arc::new(Reversed);
        modules.deployment=injected(wire.llm.clone());
        let turn=search_turn(&f).await;
        let ctx=search_context(&turn,"tool:0").await.unwrap();
        let outcome=run(&f,&turn,wire.llm.clone(),&permits,&mut AgentTrace::new(Uuid::from_u128(100),turn.id)).await.unwrap();
        assert_eq!(outcome.text,"complete");
        wire.verify(name,&encoded);
        let db=f.conversation.db.as_ref().unwrap();
        let row=db.query_one(Statement::from_string(DatabaseBackend::Postgres,
            "SELECT m.media_id, m.bytes, m.ordinal, e.completion,
              (SELECT count(*) FROM execution_media) AS n,
              (SELECT count(*) FROM execution_events WHERE evidence::text LIKE '%iVBOR%') AS leaks
             FROM execution_effects e JOIN execution_media m USING(effect_id,claim_id)
             WHERE e.model_call_id='call-0' AND e.status='succeeded'")).await.unwrap().unwrap();
        let completion:Value=row.try_get("","completion").unwrap();
        let size=serde_json::to_vec(&completion).unwrap().len();
        assert!(size < 2048, "the receipt should contain only metadata");
        assert!(size < MAX_RECEIPT_BYTES && MAX_RECEIPT_BYTES < image.len());
        assert_eq!(row.try_get::<i64>("","n").unwrap(),1);
        assert_eq!(row.try_get::<i64>("","leaks").unwrap(),0);
        assert_eq!(row.try_get::<i32>("","ordinal").unwrap(),2);
        assert!(row.try_get::<Vec<u8>>("","bytes").unwrap()==image);
        let id:Uuid=row.try_get("","media_id").unwrap();
        assert_eq!(completion["receipt"]["presentation"][2]["media_id"],json!(id));
        assert_eq!(completion["receipt"]["call_id"],"call-0");
        let call=ToolCall {call_id:"call-0".into(),tool_name:name.clone(),arguments:json!({"text":"rich"})};
        let ToolAdmission::Recorded(original)=f.modules.execution.invoke(call,&ctx,Some(permit)).await else { panic!("ledger replay unavailable") };
        let result=ToolResult {call_id:"call-0".into(),success:true,presentation:None,display:None,output:json!({
            "effect_id":original.effect_id,"model_call_id":original.model_call_id,"context_id":original.context_id,
            "intent_digest":original.intent_digest,"status":"succeeded","tool_name":name,"completion":completion
        })};
        let disclose=async |ctx:&ToolContext,result:&ToolResult,allow:bool| f.modules.execution.presentation(ctx,permit,result,allow).await;
        assert!(disclose(&ctx,&result,true).await.is_ok());
        assert!(disclose(&ctx,&result,false).await.is_err());
        let mut wrong=result.clone();
        wrong.call_id="call-1".into();
        assert!(disclose(&ctx,&wrong,true).await.is_err());
        let mut forged=result.clone();
        forged.output["completion"]["receipt"]["presentation"][2]["media_id"]=json!(Uuid::new_v4());
        assert!(disclose(&ctx,&forged,true).await.is_err());
        let mut other=ctx.clone();
        other.invocation_key="tool:1".into();
        assert!(disclose(&other,&result,true).await.is_err());
        db.execute_unprepared("UPDATE execution_media SET expires_at=clock_timestamp()-interval '1s'").await.unwrap();
        assert!(disclose(&ctx,&result,true).await.is_err());
        let repository=ExecutionRepository::new(db.clone());
        for _ in 0..2 {
            repository.recover_expired(256).await.unwrap();
            assert_eq!(db.query_one(Statement::from_string(DatabaseBackend::Postgres,"SELECT count(*) AS n FROM execution_media")).await.unwrap().unwrap().try_get::<i64>("","n").unwrap(),0);
        }
        assert_eq!(remote.call_count(),3);
        assert_eq!(effect_count(&f).await,3);
        remote.close().await;
        eprintln!("P2-05 image_bytes={} receipt_bytes={size} ordered=4 media_refs=1 model_http=2 mcp_calls=3 effects=3 duplicate_replays=0 expired_remaining=0",image.len());
    }).await;
}

#[tokio::test]
async fn p2_05_failed_image_insert_preserves_success_and_wrong_adapter_id_stops_the_batch() {
    with_search_fixture(|mut f,_| async move {
        use crate::providers::adapter::{ToolPresentation, ToolContentPart, ToolImageMimeType};
        let calls=Arc::new(AtomicUsize::new(0));
        let seen=calls.clone();
        let dynamic=DynamicTool::new("probe","Synthetic image",json!({"type":"object"}),move |_,args| {
            seen.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(ToolResult { call_id:if args["bad"]==true {"wrong".into()} else {String::new()},
                    success:true, display:None, output:json!({}),presentation:Some(ToolPresentation::parts(vec![
                        ToolContentPart::image_base64(STANDARD.encode(receipt_test_png(70000)),ToolImageMimeType::Png)
                    ])?) })
            })
        }).unwrap();
        let permits=register(&f,ToolEntry::dynamic(dynamic,"builtin","probe",false,None,json!({})).unwrap()).await;
        Arc::get_mut(&mut f.modules).unwrap().runner=Arc::new(NeutralRunner);
        let db=f.conversation.db.as_ref().unwrap();
        db.execute_unprepared("ALTER TABLE execution_media ADD CONSTRAINT injected_failure CHECK (false)").await.unwrap();
        let turn=search_turn(&f).await;
        let ctx=search_context(&turn,"probe:0").await.unwrap();
        let call=ToolCall {call_id:"valid".into(),tool_name:"probe".into(),arguments:json!({})};
        let result=tools::execute_turn_tool_call(&f.modules,&call,&permits,&ctx,&turn).await.unwrap();
        assert!(result.success);
        assert_eq!(result.output["completion"]["receipt"]["presentation_status"],"media_storage_unavailable");
        let replay=f.modules.execution.invoke(call,&ctx,permits.get("probe")).await;
        assert!(matches!(replay,ToolAdmission::Recorded(record) if record.status==crate::modules::execution::types::EffectStatus::Succeeded));
        assert_eq!(calls.load(Ordering::SeqCst),1);

        let next=search_turn(&f).await;
        let mock=MockCompletionModel::from_stream_turns([vec![
            MockStreamEvent::tool_call("original","probe",json!({"bad":true})),
            MockStreamEvent::tool_call("later","probe",json!({"bad":false})),
            done(FinishReason::ToolCalls)
        ]]);
        let outcome=run(&f,&next,Arc::new(LlmService::from_model("unknown",mock.clone())),&permits,&mut AgentTrace::new(Uuid::from_u128(100),next.id)).await.unwrap();
        assert!(outcome.text.contains("unknown"));
        assert_eq!(mock.requests().len(),1);
        assert_eq!(calls.load(Ordering::SeqCst),2);
        assert_eq!(effect_count(&f).await,2);
        eprintln!("P2-05 media_insert_failed=1 durable_success=1 retries=0 wrong_call=unknown subsequent_actions=0");
    }).await;
}
