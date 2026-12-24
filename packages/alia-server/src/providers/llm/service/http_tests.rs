use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn accept(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.unwrap());
        assert!(head.len() < 16384);
    }
    let head = String::from_utf8(head).unwrap();
    let len = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    assert!(len < 65536);
    let mut body = vec![0; len];
    socket.read_exact(&mut body).await.unwrap();
    (
        socket,
        format!("{head}{}", String::from_utf8(body).unwrap()),
    )
}

fn model(api: Api, base_url: String) -> LlmService {
    configured_model(api, base_url, "before-model", Default::default())
}

fn configured_model(
    api: Api,
    base_url: String,
    model: &str,
    request: LlmRequestOptionsSection,
) -> LlmService {
    let config = Config {
        api,
        credential: Credential {
            reference: String::new(),
            value: "before-key".into(),
        },
        base_url,
        model: model.into(),
        request,
        probe: false,
    };
    let mut service = LlmService::from_model("fixture", build_model(&config, &[]).unwrap());
    service.config = Some(Arc::new(config));
    service
}

async fn exchange(
    api: Api,
    body: Vec<u8>,
    streaming: bool,
    chunk: usize,
    end: bool,
) -> Result<CompletionResponse> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = model(api, format!("http://{}", listener.local_addr().unwrap()));
    let request = async {
        let request = CompletionRequest::new(Message::user("hello"));
        if !streaming {
            return llm.completion(request).await;
        }
        let (mut stream, _step) = llm.completion_stream(request).await?;
        while let Some(item) = stream.next().await {
            item?;
        }
        let response = stream.finish().await?;
        validate_response(&response)?;
        Ok(response)
    };
    let peer = async {
        let (mut socket, request) = accept(&listener).await;
        assert!(request.contains("before-key"));
        let mime = if streaming {
            "text/event-stream"
        } else {
            "application/json"
        };
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        for piece in body.chunks(chunk) {
            if socket
                .write_all(format!("{:x}\r\n", piece.len()).as_bytes())
                .await
                .is_err()
                || socket.write_all(piece).await.is_err()
                || socket.write_all(b"\r\n").await.is_err()
            {
                return;
            }
        }
        if end {
            let _ = socket.write_all(b"0\r\n\r\n").await;
        } else {
            let mut byte = [0];
            match socket.read(&mut byte).await {
                Ok(0) => {}
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                other => panic!("response must be cancelled before peer EOF: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (result, ()) = tokio::join!(request, peer);
        result
    })
    .await
    .expect("local HTTP fixture deadline")
}

fn sse(value: Value) -> String {
    format!("data: {value}\n\n")
}
fn chat_delta(text: &str, reason: Value) -> String {
    sse(
        json!({"id":"r1","model":"fixture","choices":[{"index":0,"delta":{"content":text},"finish_reason":reason}]}),
    )
}
fn anthropic_event(kind: &str, mut value: Value) -> String {
    value["type"] = kind.into();
    format!("event: {kind}\ndata: {value}\n\n")
}
fn anthropic_stream() -> String {
    anthropic_event(
        "message_start",
        json!({"message":{"id":"r1","role":"assistant","model":"fixture","content":[],"usage":{"input_tokens":1,"output_tokens":0}}}),
    ) + &anthropic_event(
        "content_block_start",
        json!({"index":0,"content_block":{"type":"text","text":""}}),
    ) + &anthropic_event(
        "content_block_delta",
        json!({"index":0,"delta":{"type":"text_delta","text":"你好🌍"}}),
    ) + &anthropic_event("content_block_stop", json!({"index":0}))
        + &anthropic_event(
            "message_delta",
            json!({"delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}}),
        )
}

#[tokio::test]
async fn strict_streams_preserve_unicode_and_require_provider_terminal() {
    let complete = chat_delta("你好🌍", json!("stop")) + "data: [DONE]\n\n";
    assert_eq!(
        exchange(Api::Chat, complete.into_bytes(), true, 1, true)
            .await
            .unwrap()
            .text(),
        "你好🌍"
    );
    assert!(
        exchange(
            Api::Chat,
            chat_delta("partial", json!("stop")).into_bytes(),
            true,
            17,
            true
        )
        .await
        .is_err()
    );
    let anth = anthropic_stream();
    assert!(
        exchange(
            Api::Anthropic {
                version: "2023-06-01".into()
            },
            anth.clone().into_bytes(),
            true,
            11,
            true
        )
        .await
        .is_err()
    );
    let complete = anth + &anthropic_event("message_stop", json!({}));
    assert_eq!(
        exchange(
            Api::Anthropic {
                version: "2023-06-01".into()
            },
            complete.into_bytes(),
            true,
            1,
            true
        )
        .await
        .unwrap()
        .text(),
        "你好🌍"
    );
    let gem = sse(
        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"你好🌍"}]},"finishReason":"STOP"}],"modelVersion":"fixture"}),
    );
    assert_eq!(
        exchange(Api::Gemini, gem.into_bytes(), true, 1, true)
            .await
            .unwrap()
            .text(),
        "你好🌍"
    );
    assert!(
        exchange(Api::Chat, b"data: \xff\n\n".to_vec(), true, 1, true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn invalid_tool_arguments_and_duplicate_identity_fail_before_execution() {
    for arguments in ["", "null", "[]", "\"{}\"", "{\"x\":1"] {
        let body=json!({"id":"r1","choices":[{"message":{"role":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":"echo","arguments":arguments}}]},"finish_reason":"tool_calls"}]}).to_string();
        assert!(
            exchange(Api::Chat, body.into_bytes(), false, 4096, true)
                .await
                .is_err(),
            "accepted {arguments}"
        );
    }
    for id in ["", "same"] {
        let calls = (0..2)
            .map(|_| json!({"id":id,"type":"function","function":{"name":"echo","arguments":"{}"}}))
            .collect::<Vec<_>>();
        let body=json!({"id":"r1","choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]}).to_string();
        assert!(
            exchange(Api::Chat, body.into_bytes(), false, 4096, true)
                .await
                .is_err()
        );
    }
    let body=json!({"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"echo","args":null}}]},"finishReason":"STOP"}]}).to_string();
    assert!(
        exchange(Api::Gemini, body.into_bytes(), false, 4096, true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn budgets_close_unfinished_streams_and_unary_bodies() {
    for api in [
        Api::Chat,
        Api::Responses,
        Api::Anthropic {
            version: "2023-06-01".into(),
        },
        Api::Gemini,
    ] {
        assert!(
            exchange(
                api.clone(),
                vec![b' '; 4 * 1024 * 1024 + 1],
                false,
                4096,
                false
            )
            .await
            .is_err()
        );
        assert!(
            exchange(
                api,
                format!("data: {}", "x".repeat(256 * 1024)).into_bytes(),
                true,
                4096,
                false
            )
            .await
            .is_err()
        );
    }
}

#[tokio::test]
async fn stalled_requests_keep_the_client_identity_and_cancel_transport_on_drop() {
    for api in [
        Api::Chat,
        Api::Responses,
        Api::Anthropic {
            version: "2023-06-01".into(),
        },
        Api::Gemini,
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = model(api, format!("http://{}", listener.local_addr().unwrap()));
        let mut generation = Box::pin(llm.text(&[]));
        let (mut socket,request)=tokio::time::timeout(Duration::from_secs(3),async { tokio::select! { result=&mut generation=>panic!("early result {result:?}"),request=accept(&listener)=>request } }).await.unwrap();
        assert!(request.contains("before-key") && request.contains("before-model"));
        let updates = std::collections::BTreeMap::from([("model".into(), json!("after-model"))]);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), llm.apply_settings(&updates))
                .await
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert_eq!(llm.config.as_ref().unwrap().model, "before-model");
        drop(generation);
        let mut byte = [0];
        let closed = tokio::time::timeout(Duration::from_secs(2), socket.read(&mut byte))
            .await
            .unwrap();
        assert!(matches!(closed, Ok(0)) || closed.is_err());
    }
}

#[tokio::test]
async fn responses_and_unary_providers_keep_native_calls_without_raw_payloads() {
    let response = json!({"id":"r1","status":"completed","output":[{"type":"message","id":"m1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hello"}]}]});
    let streamed = sse(json!({"type":"response.completed","response":response}));
    let result = exchange(Api::Responses, streamed.into_bytes(), true, 11, true)
        .await
        .unwrap();
    assert_eq!(result.text(), "hello");
    assert!(result.raw.is_null());
    assert_eq!(
        exchange(
            Api::Responses,
            response.to_string().into_bytes(),
            false,
            17,
            true
        )
        .await
        .unwrap()
        .text(),
        "hello"
    );
    let anthropic = json!({"id":"r1","type":"message","role":"assistant","model":"fixture","content":[{"type":"tool_use","id":"c1","name":"echo","input":{"value":1}}],"stop_reason":"tool_use","usage":{"input_tokens":1,"output_tokens":1}});
    let anthropic_call = anthropic_event(
        "message_start",
        json!({"message":{"id":"r1","role":"assistant","model":"fixture","content":[],"usage":{"input_tokens":1,"output_tokens":0}}}),
    ) + &anthropic_event(
        "content_block_start",
        json!({"index":0,"content_block":{"type":"tool_use","id":"c1","name":"echo","input":{}}}),
    ) + &anthropic_event(
        "content_block_delta",
        json!({"index":0,"delta":{"type":"input_json_delta","partial_json":"{\"value\":1}"}}),
    ) + &anthropic_event("content_block_stop", json!({"index":0}))
        + &anthropic_event(
            "message_delta",
            json!({"delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":1}}),
        )
        + &anthropic_event("message_stop", json!({}));
    let gemini = json!({"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"id":"c1","name":"echo","args":{"value":1}}}]},"finishReason":"STOP"}]});
    for (api, tool_events, unary) in [
        (
            Api::Anthropic {
                version: "2023-06-01".into(),
            },
            anthropic_call,
            anthropic,
        ),
        (Api::Gemini, sse(gemini.clone()), gemini),
    ] {
        use crate::agent_runner::{ModelTurnRequest, RunnerMessage};
        use crate::providers::adapter::ToolDefinition;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = model(api, format!("http://{}", listener.local_addr().unwrap()));
        let turn = async {
            let result = llm
                .generate_turn(ModelTurnRequest {
                    messages: vec![RunnerMessage::User("hello".into())],
                    tools: vec![
                        ToolDefinition::new(
                            "echo",
                            "Echo",
                            json!({"type":"object","properties":{"value":{"type":"integer"}}}),
                            "builtin",
                        )
                        .unwrap(),
                    ],
                    tool_choice: None,
                })
                .await
                .unwrap();
            assert_eq!(result.tool_calls.len(), 1);
            let call = &result.tool_calls[0];
            assert_eq!(call.call_id, "c1");
            assert_eq!(call.tool_name, "echo");
            assert_eq!(call.arguments, json!({"value":1}));
            assert!(result.continuity.is_some());
            let error = llm
                .text(&[ChatMessage::new("user", "hello")])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("text task returned a tool call"));
        };
        let peer = async {
            for (mime, body, declared) in [
                ("text/event-stream", tool_events, true),
                ("application/json", unary.to_string(), false),
            ] {
                let (mut socket, request) = accept(&listener).await;
                let body_json: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                assert_eq!(body_json.get("tools").is_some(), declared);
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(turn, peer) })
            .await
            .unwrap();
    }
    for id in ["", "ok"] {
        let response=json!({"id":"r1","status":"completed","output":[{"type":"function_call","call_id":id,"name":"echo","arguments":if id.is_empty(){"{}"}else{"null"}}]}).to_string();
        assert!(
            exchange(Api::Responses, response.into_bytes(), false, 17, true)
                .await
                .is_err()
        );
    }
}

async fn configured_request_body(api: Api, options: LlmRequestOptionsSection) -> Value {
    let response = match &api {
        Api::Chat => {
            json!({"id":"r1","model":"fixture","choices":[{"index":0,"message":{"role":"assistant","content":"{}"},"finish_reason":"stop"}]})
        }
        Api::Responses => {
            json!({"id":"r1","object":"response","model":"fixture","status":"completed","output":[{"type":"message","id":"m1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"{}","annotations":[]}]}]})
        }
        Api::Gemini => {
            json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"{}"}]},"finishReason":"STOP"}]})
        }
        Api::Anthropic { .. } => unreachable!(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = configured_model(
        api,
        format!("http://{}", listener.local_addr().unwrap()),
        "before-model",
        options,
    );
    let messages = [ChatMessage::new("user", "Return a JSON object.")];
    let request = llm.text(&messages);
    let peer = async {
        let (mut socket, request) = accept(&listener).await;
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        let response = response.to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
        body
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (result, body) = tokio::join!(request, peer);
        assert_eq!(result.unwrap(), "{}");
        body
    })
    .await
    .expect("request format fixture deadline")
}

#[tokio::test]
async fn profile_json_modes_and_schema_names_reach_each_native_protocol() {
    let options = LlmRequestOptionsSection {
        json_mode: true,
        ..Default::default()
    };
    let chat = configured_request_body(Api::Chat, options.clone()).await;
    assert_eq!(chat["response_format"], json!({"type":"json_object"}));
    let responses = configured_request_body(Api::Responses, options.clone()).await;
    assert_eq!(responses["text"]["format"], json!({"type":"json_object"}));
    let gemini = configured_request_body(Api::Gemini, options).await;
    assert_eq!(
        gemini["generationConfig"]["responseMimeType"],
        "application/json"
    );
    for api in [Api::Chat, Api::Responses] {
        let is_chat = matches!(api, Api::Chat);
        let body = configured_request_body(api, LlmRequestOptionsSection {
            json_schema_name: Some("profile_answer".into()),
            json_schema: Some(json!({"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false})),
            ..Default::default()
        }).await;
        let schema = if is_chat {
            &body["response_format"]["json_schema"]
        } else {
            &body["text"]["format"]
        };
        assert_eq!(schema["name"], "profile_answer");
        assert_eq!(schema["schema"]["properties"]["answer"]["type"], "string");
    }
}

#[tokio::test]
async fn p2_05_native_replay_orders_signed_calls_without_promoting_foreign_json() {
    use crate::agent_runner::{ModelTurnRequest, RunnerMessage, RunnerToolResult, ToolChoice};
    use crate::providers::adapter::{ToolDefinition, ToolResult};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut llm = configured_model(
        Api::Gemini,
        format!("http://{}", listener.local_addr().unwrap()),
        "gemini-3-flash-preview",
        Default::default(),
    );

    llm.combinations.push("multimodal_tools".into());
    llm.combinations.push("tool_images".into());
    use base64::{Engine, engine::general_purpose::STANDARD};
    let pdf = STANDARD.encode(include_bytes!(
        "../../../../tests/fixtures/native-probe.pdf"
    ));
    let parts: Arc<[_]> = Arc::from([
        crate::media::NativePart::Text {
            text: "read both".into(),
        },
        crate::media::NativePart::Document {
            start_page: None,
            end_page: None,
            data: pdf.clone(),
        },
    ]);
    let turn = async {
        let mut messages = vec![RunnerMessage::User("read both".into())];
        let definition = ToolDefinition::new(
            "read",
            "Read a counter",
            json!({"type":"object"}),
            "builtin",
        )
        .unwrap();
        let first = llm
            .generate_turn(ModelTurnRequest {
                messages: messages.clone(),
                tools: vec![definition.clone()],
                tool_choice: None,
            })
            .await
            .unwrap();
        assert_eq!(first.tool_calls.len(), 2);
        let legacy_image =
            json!({"type":"image","data":{"type":"base64","value":"AQID"},"media_type":"png"});
        let mut results = Vec::new();
        for call in first.tool_calls.iter().rev() {
            let output = json!({"counter":call.arguments["n"],"foreign":[legacy_image]});
            let result = ToolResult {
                call_id: call.call_id.clone(),
                success: true,
                output,
                presentation: None,
                display: None,
            };
            results.push(RunnerToolResult {
                origin: None,
                provenance: (uuid::Uuid::nil(), 0),
                tool_name: call.tool_name.clone(),
                result,
            });
        }
        messages.push(RunnerMessage::Assistant {
            text: first.text,
            tool_calls: first.tool_calls,
            continuity: first.continuity,
        });
        let mut incorrect = results.clone();
        incorrect[0].result.call_id = "wrong-id".into();
        let mut invalid = messages.clone();
        invalid.push(RunnerMessage::ToolResults(incorrect));
        let error = llm
            .generate_turn(ModelTurnRequest {
                messages: invalid,
                tools: vec![definition.clone()],
                tool_choice: Some(ToolChoice::None),
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not match"));
        messages.push(RunnerMessage::ToolResults(results));
        let second = llm
            .generate_turn(ModelTurnRequest {
                messages,
                tools: vec![definition],
                tool_choice: Some(ToolChoice::None),
            })
            .await
            .unwrap();
        assert_eq!(second.text, "done");
    };
    let peer = async {
        let calls = json!([
            {"functionCall":{"name":"read","args":{"n":1}},"thoughtSignature":"c2ln"},
            {"functionCall":{"name":"read","args":{"n":2},"id":"from-provider"}}
        ]);
        for (round, parts) in [calls, json!([{"text":"done"}])].into_iter().enumerate() {
            let (mut socket, request) = accept(&listener).await;
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let source = body["contents"][0]["parts"].as_array().unwrap();
            assert_eq!(source.len(), 2);
            assert_eq!(source[0]["text"], "read both");
            assert_eq!(source[1]["inlineData"]["mimeType"], "application/pdf");
            assert!(source[1]["inlineData"]["data"] == pdf);
            if round == 1 {
                assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "NONE");
                let sent = &body["contents"][1]["parts"];
                assert_eq!(sent[0]["thoughtSignature"], "c2ln");
                let results = body["contents"][2]["parts"].as_array().unwrap();
                assert_eq!(results.len(), 2);
                for (i, part) in results.iter().enumerate() {
                    let receipt = &part["functionResponse"];
                    assert_eq!(receipt["name"], "read");
                    let value = &receipt["response"]["result"];
                    assert_eq!(value["counter"], i + 1);
                    assert_eq!(value["foreign"][0]["type"], "image");
                    assert!(receipt.get("parts").is_none());
                    let id = sent[i]["functionCall"]["id"].as_str().unwrap();
                    assert_eq!(receipt["id"], id);
                }
                assert_eq!(sent[1]["functionCall"]["id"], "from-provider");
                eprintln!(
                    "Gemini summary request: choice=NONE, signed first call, {} paired results, wrong ID refused, third-party JSON preserved",
                    results.len()
                );
            }
            let body = sse(
                json!({"candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP"}]}),
            );
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        }
    };
    let turn = crate::media::with_parts(parts, turn);
    tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(turn, peer) })
        .await
        .unwrap();
}

#[cfg(feature = "llm-gemini")]
#[tokio::test]
async fn mixed_media_stream_requires_its_own_combination_and_leaves_text_requests_clean() {
    use crate::{
        bootstrap::factory::create_llm,
        config::{GeminiProviderSection, LlmProviderProfileSection, ServerConfig},
        media::{NativePart, with_parts},
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config: ServerConfig =
        toml::from_str(include_str!("../../../../../../config/server.example.toml")).unwrap();
    let mut deployment = config.deployment;
    let id = &deployment.conversation;
    let profile = deployment.profiles.get_mut(id).unwrap();
    profile.model = "gemini-3-flash-preview".into();
    profile.request.max_output_tokens = 173;
    profile.combinations = ["text", "text_stream", "multimodal", "multimodal_stream"]
        .map(str::to_string)
        .to_vec();
    deployment.providers.insert(
        profile.provider.clone(),
        LlmProviderProfileSection::Gemini(GeminiProviderSection {
            base_url: format!("http://{}/v1beta", listener.local_addr().unwrap()),
            ..Default::default()
        }),
    );
    let enabled = create_llm(&deployment, id).unwrap();
    deployment.profiles.get_mut(id).unwrap().combinations.pop();
    let disabled = create_llm(&deployment, id).unwrap();
    let media: Arc<[_]> = Arc::from([
        NativePart::Text {
            text: "first".into(),
        },
        NativePart::Document {
            start_page: None,
            end_page: None,
            data: STANDARD.encode(include_bytes!(
                "../../../../tests/fixtures/native-probe.pdf"
            )),
        },
        NativePart::Text {
            text: "last".into(),
        },
    ]);
    let messages = [ChatMessage::new("user", "first\nlast")];
    let turn = async {
        let mut stream = with_parts(media.clone(), enabled.text_stream(&messages))
            .await
            .unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), "ok");
        assert!(stream.next().await.is_none());
        for restricted in [
            NativePart::Video {
                data: STANDARD.encode(include_bytes!("../../../../tests/fixtures/av-probe.mp4")),
                start_ms: Some(1),
                end_ms: Some(2),
            },
            NativePart::Audio {
                data: STANDARD.encode(b"RIFF0000WAVE"),
                mime_type: "audio/wav".into(),
                start_ms: Some(1),
                end_ms: Some(2),
            },
            NativePart::Document {
                data: STANDARD.encode(include_bytes!(
                    "../../../../tests/fixtures/native-probe.pdf"
                )),
                start_page: Some(1),
                end_page: Some(1),
            },
        ] {
            let scoped: Arc<[_]> = Arc::from([
                NativePart::Text {
                    text: "first\nlast".into(),
                },
                restricted,
            ]);
            let error = with_parts(scoped, enabled.text_stream(&messages))
                .await
                .err()
                .unwrap();
            assert!(error.to_string().contains("unprocessed"));
        }
        let blocked = with_parts(media.clone(), disabled.text_stream(&messages)).await;
        assert!(
            blocked
                .err()
                .unwrap()
                .to_string()
                .contains("multimodal_stream")
        );
        let mut tools = text_request(&messages).unwrap();
        tools.tools.push(rig_core::completion::ToolDefinition::new(
            rig_core::message::ToolName::new("read".to_string()).unwrap(),
            "read".to_string(),
            json!({"type":"object"}),
        ));
        let blocked = with_parts(media, enabled.completion_stream(tools)).await;
        assert!(
            blocked
                .err()
                .unwrap()
                .to_string()
                .contains("multimodal_tools")
        );
        let mut overridden = text_request(&messages).unwrap();
        overridden.additional_params = Some(json!({"model":"other"}));
        assert!(enabled.completion(overridden).await.is_err());
        let mut selected = text_request(&messages).unwrap();
        selected.model = Some("other".into());
        assert!(enabled.completion(selected).await.is_err());
        let mut overspend = text_request(&messages).unwrap();
        overspend.max_tokens = Some(174);
        assert!(enabled.completion(overspend).await.is_err());
        assert_eq!(disabled.text(&messages).await.unwrap(), "ok");
    };
    let peer = async {
        let reply = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}]});
        for streaming in [true, false] {
            let (mut socket, request) = accept(&listener).await;
            let (head, body) = request.split_once("\r\n\r\n").unwrap();
            let body: Value = serde_json::from_str(body).unwrap();
            let parts = body["contents"][0]["parts"].as_array().unwrap();
            assert_eq!(body["generationConfig"]["maxOutputTokens"], 173);
            let (mime, response) = if streaming {
                assert!(head.starts_with(
                    "POST /v1beta/models/gemini-3-flash-preview:streamGenerateContent"
                ));
                assert_eq!(parts.len(), 3);
                assert_eq!(parts[0]["text"], "first");
                assert_eq!(parts[1]["inlineData"]["mimeType"], "application/pdf");
                assert!(
                    parts[1]["inlineData"]["data"]
                        == STANDARD.encode(include_bytes!(
                            "../../../../tests/fixtures/native-probe.pdf"
                        ))
                );
                assert_eq!(parts[2]["text"], "last");
                ("text/event-stream", sse(reply.clone()))
            } else {
                assert!(
                    head.starts_with("POST /v1beta/models/gemini-3-flash-preview:generateContent")
                );
                assert_eq!(parts.len(), 1);
                assert_eq!(parts[0]["text"], "first\nlast");
                ("application/json", reply.to_string())
            };
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(turn, peer) })
        .await
        .unwrap();
    assert_eq!(
        listener.into_std().unwrap().accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn revoked_credential_stops_the_next_request_and_probe_before_transport() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut service = model(
        Api::Chat,
        format!("http://{}", listener.local_addr().unwrap()),
    );
    let cfg = Arc::get_mut(service.config.as_mut().unwrap()).unwrap();
    cfg.probe = true;
    let positive = async {
        assert!(matches!(
            service.health_check().await,
            ModuleHealth::Healthy
        ));
    };
    let peer = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await.unwrap());
            assert!(head.len() <= 8192);
        }
        let head = String::from_utf8(head).unwrap();
        assert!(head.starts_with("GET /models/before-model HTTP/1.1"));
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer before-key")
        );
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(positive, peer)
    })
    .await
    .unwrap();
    {
        let mut pending = service.text_stream(&[]).await.unwrap();
        service.stop().await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), pending.next())
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        service.start().await.unwrap();
    }
    // A missing synthetic reference simulates a credential revoked between rounds
    // without mutating the environment of any concurrent test.
    let cfg = Arc::get_mut(service.config.as_mut().unwrap()).unwrap();
    cfg.credential.reference = format!("ALIA_MODEL_ABSENT_{}", uuid::Uuid::new_v4().simple());
    assert!(service.check_active().is_err());
    assert!(service.text(&[]).await.is_err());
    assert!(service.text_stream(&[]).await.is_err());
    assert!(matches!(
        service.health_check().await,
        ModuleHealth::Unhealthy(_)
    ));
    assert_eq!(
        listener.into_std().unwrap().accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[cfg(all(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
))]
#[tokio::test]
async fn tool_image_replay_preserves_the_call_identity_only_on_native_receipt_protocols() {
    use rig_core::message::{AssistantMessage, ImageMediaType, ToolName, ToolResultContent};
    const IMAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    for (api, model_name) in [
        (Api::Responses, "gpt-4o"),
        (
            Api::Anthropic {
                version: "2023-06-01".into(),
            },
            "claude-sonnet-4-20250514",
        ),
        (Api::Gemini, "gemini-3-flash-preview"),
        (Api::Chat, "gpt-4o"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        use crate::config::{
            AnthropicProviderSection, GeminiProviderSection, OpenAiProviderSection,
        };
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let openai = OpenAiProviderSection {
            base_url: base_url.clone(),
            api_family: if matches!(api, Api::Chat) {
                OpenAiApiFamily::ChatCompletions
            } else {
                OpenAiApiFamily::Responses
            },
            ..Default::default()
        };
        let anthropic = AnthropicProviderSection {
            base_url: base_url.clone(),
            ..Default::default()
        };
        let gemini = GeminiProviderSection {
            base_url: base_url.clone(),
            ..Default::default()
        };
        let provider = match api {
            Api::Responses | Api::Chat => LlmProviderProfileRef::OpenAi(&openai),
            Api::Anthropic { .. } => LlmProviderProfileRef::Anthropic(&anthropic),
            Api::Gemini => LlmProviderProfileRef::Gemini(&gemini),
        };
        let mut profile: LlmProfileSection = serde_json::from_value(
            json!({"provider":"local","model": model_name,"combinations":["text","text_tools"]}),
        )
        .unwrap();
        let disabled = LlmService::from_profile("reader", &profile, provider).unwrap();
        let name = ToolName::new("read".to_owned()).unwrap();
        let call = AssistantContent::tool_call("call_1", name.clone(), json!({}));
        let AssistantContent::ToolCall(ref invoked) = call else {
            unreachable!()
        };
        let receipt = invoked.result(vec![
            ToolResultContent::text("caption"),
            ToolResultContent::image_base64(IMAGE, Some(ImageMediaType::PNG), None),
        ]);
        let mut request = CompletionRequest::new(Message::user("read"));
        request
            .tools
            .push(rig_core::completion::ToolDefinition::new(
                name,
                "read".to_string(),
                json!({"type":"object"}),
            ));
        request
            .chat_history
            .push(Message::Assistant(AssistantMessage::new(vec![call])));
        request
            .chat_history
            .push(Message::tool_results(vec![receipt]));
        let error = disabled.request_model(&mut request, true).err().unwrap();
        assert!(error.to_string().contains("tool_images"));
        profile.combinations.push("tool_images".into());
        let enabled = LlmService::from_profile("reader", &profile, provider);
        if matches!(api, Api::Chat) {
            assert!(enabled.is_err());
        } else {
            assert!(enabled.is_ok());
        }
        if matches!(api, Api::Gemini) {
            profile.model = "gemini-2.5-flash".into();
            assert!(LlmService::from_profile("reader", &profile, provider).is_err());
        }
        let peer = async {
            let (mut socket, sent) = accept(&listener).await;
            let doc: Value = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
            let body = match api {
                Api::Responses => {
                    let receipt = doc["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|part| part["type"] == "function_call_output")
                        .unwrap();
                    assert_eq!(receipt["call_id"], "call_1");
                    assert_eq!(receipt["output"][0]["type"], "input_text");
                    assert_eq!(receipt["output"][1]["type"], "input_image");
                    assert!(
                        receipt["output"][1]["image_url"]
                            == format!("data:image/png;base64,{IMAGE}")
                    );
                    sse(
                        json!({"type":"response.completed","response":{"id":"r1","status":"completed","output":[{"type":"message","id":"m1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"ok"}]}]}}),
                    )
                }
                Api::Anthropic { .. } => {
                    let receipt = &doc["messages"][2]["content"][0];
                    assert_eq!(receipt["type"], "tool_result");
                    assert_eq!(receipt["tool_use_id"], "call_1");
                    assert_eq!(receipt["content"][0]["type"], "text");
                    assert_eq!(receipt["content"][1]["source"]["media_type"], "image/png");
                    assert!(receipt["content"][1]["source"]["data"] == IMAGE);
                    anthropic_stream() + &anthropic_event("message_stop", json!({}))
                }
                Api::Gemini => {
                    let receipt = &doc["contents"][2]["parts"][0]["functionResponse"];
                    assert_eq!(receipt["id"], "call_1");
                    assert_eq!(receipt["name"], "read");
                    assert_eq!(receipt["parts"][0]["inlineData"]["mimeType"], "image/png");
                    assert!(receipt["parts"][0]["inlineData"]["data"] == IMAGE);
                    sse(
                        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}]}),
                    )
                }
                Api::Chat => {
                    let receipt = &doc["messages"][2];
                    assert_eq!(receipt["role"], "tool");
                    assert_eq!(receipt["tool_call_id"], "call_1");
                    assert!(!receipt.to_string().contains(IMAGE));
                    assert_eq!(doc["messages"][3]["role"], "user");
                    assert!(doc["messages"][3].to_string().contains(IMAGE));
                    chat_delta("ok", json!("stop")) + "data: [DONE]\n\n"
                }
            };
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        };
        let turn = async {
            let response = match enabled {
                Ok(llm) => llm.stream_rig_turn(request).await.unwrap(),
                // Inspect unguarded Rig for the negative control only. Chat
                // silently moves the image into an unrelated user message.
                Err(_) => disabled
                    .model
                    .stream(request)
                    .unwrap()
                    .finish()
                    .await
                    .unwrap(),
            };
            assert!(!response.text().is_empty());
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(turn, peer) })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn p1_06_http_rate_limit_does_not_trigger_a_second_wire_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = model(
        Api::Chat,
        format!("http://{}", listener.local_addr().unwrap()),
    );
    let first = llm.text(&[]);
    let reply = async {
        let (mut socket, _) = accept(&listener).await;
        socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
    };
    let (outcome, _) =
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(first, reply) })
            .await
            .unwrap();
    assert!(outcome.is_err());
    tokio::select! {
        result = llm.text(&[]) => assert!(result.unwrap_err().to_string().contains("rate limited")),
        _ = listener.accept() => panic!("rate-limited request reached transport"),
        _ = tokio::time::sleep(Duration::from_millis(500)) => panic!("rate-limited request slept"),
    }
}

#[cfg(feature = "llm-gemini")]
#[tokio::test]
async fn p3_02_reference_profiles_never_grant_audio_output_or_unbound_combinations() {
    use crate::{
        config::GeminiProviderSection,
        deployment::ModelBinding,
        media::{NativePart, with_parts},
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use rig_core::providers::gemini::extension::{GeminiOptions, ResponseModality};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1beta", listener.local_addr().unwrap());
    let provider = GeminiProviderSection {
        base_url: endpoint.clone(),
        ..Default::default()
    };
    let new = |profile: &LlmProfileSection| {
        LlmService::from_profile("speech", profile, LlmProviderProfileRef::Gemini(&provider))
    };
    let mut profile: LlmProfileSection = serde_json::from_value(json!({
        "provider":"local","model":"gemini-3-flash-preview",
        "combinations":["text","multimodal"]
    }))
    .unwrap();
    let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data\x04\0\0\0".to_vec();
    wav.extend([12, 0, 13, 0]);
    let parts: Arc<[_]> = Arc::from([NativePart::Audio {
        data: STANDARD.encode(&wav),
        mime_type: "audio/wav".into(),
        start_ms: None,
        end_ms: None,
    }]);
    let messages = [ChatMessage::new("user", "")];
    // Establish that the loopback sees a real, explicitly text-only request.
    // The four names below are profile data only and are never sent on the wire.
    let control = new(&profile).unwrap();
    let peer = async {
        let (mut socket, request) = accept(&listener).await;
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1beta/models/gemini-3-flash-preview:generateContent"));
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            request["generationConfig"]["responseModalities"],
            json!(["TEXT"])
        );
        assert!(request["contents"][0]["parts"][0]["inlineData"]["data"] == STANDARD.encode(&wav));
        let reply = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ack"}]},"finishReason":"STOP"}]}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",reply.len()).as_bytes()).await.unwrap();
    };
    let (reply, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(with_parts(parts.clone(), control.text(&messages)), peer)
    })
    .await
    .unwrap();
    assert_eq!(reply.unwrap(), "ack");

    for family in ["carbon", "neon", "hydrogen", "helium"] {
        profile.model = format!("gemini-4-{family}");
        for missing in [
            "native_audio",
            "native_audio_with_caption",
            "audio_stream",
            "live",
        ] {
            profile.combinations.push(missing.into());
            assert!(new(&profile).is_err());
            profile.combinations.pop();
        }
        let llm = Arc::new(new(&profile).unwrap());
        let mut binding = ModelBinding {
            version: 1,
            generation: uuid::Uuid::new_v4(),
            profile: "speech".into(),
            protocol: "gemini/v1beta/generateContent".into(),
            endpoint: endpoint.clone(),
            model: profile.model.clone(),
            credential_env: String::new(),
            combinations: profile.combinations.clone(),
            max_output_tokens: profile.request.max_output_tokens,
            client: llm.clone(),
        };
        llm.check_binding(&binding, "multimodal").unwrap();
        for missing in [
            "multimodal_stream",
            "multimodal_tools",
            "native_audio",
            "native_audio_with_caption",
        ] {
            assert!(llm.check_binding(&binding, missing).is_err());
        }
        binding.model.push_str("-other");
        assert!(llm.check_binding(&binding, "multimodal").is_err());
        binding.model.clone_from(&profile.model);
        binding.endpoint.push_str("/other");
        assert!(llm.check_binding(&binding, "multimodal").is_err());
        binding.endpoint.clone_from(&endpoint);
        binding.protocol = "gemini/live".into();
        assert!(llm.check_binding(&binding, "multimodal").is_err());
        binding.protocol = "gemini/v1beta/generateContent".into();
        binding.combinations.pop();
        assert!(llm.check_binding(&binding, "multimodal").is_err());

        let blocked = with_parts(parts.clone(), llm.text_stream(&messages)).await;
        assert!(
            blocked
                .err()
                .unwrap()
                .to_string()
                .contains("multimodal_stream")
        );
        for modalities in [
            vec![ResponseModality::Audio],
            vec![ResponseModality::Text, ResponseModality::Audio],
        ] {
            let request = text_request(&messages)
                .unwrap()
                .provider_option(GeminiOptions::new().response_modalities(modalities));
            let error = with_parts(parts.clone(), llm.completion(request))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("cannot be overridden"));
        }
    }
    assert_eq!(
        listener.into_std().unwrap().accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[cfg(feature = "llm-gemini")]
#[tokio::test]
async fn p3_02_generate_content_requires_a_complete_text_or_tool_terminal() {
    let answer = json!({"content":{"role":"model","parts":[{"text":"ack"}]},"finishReason":"STOP"});
    for stream in [false, true] {
        for (candidate, valid) in [
            (answer.clone(), true),
            (json!({"content":answer["content"]}), false),
            (
                json!({"content":answer["content"], "finishReason":"MAX_TOKENS"}),
                false,
            ),
            (
                json!({"content":{"role":"model","parts":[{"text":" "}]},"finishReason":"STOP"}),
                false,
            ),
            (
                json!({"content":{"role":"model","parts":[{"text":"ack"},{"unexpected":true}]},"finishReason":"STOP"}),
                false,
            ),
        ] {
            let frame = json!({"candidates":[candidate]});
            let body = if stream {
                sse(frame)
            } else {
                frame.to_string()
            };
            let result = exchange(Api::Gemini, body.into_bytes(), stream, 17, true).await;
            assert_eq!(
                result.is_ok(),
                valid,
                "incorrect GenerateContent terminal decision, stream={stream}"
            );
        }
    }
}

#[cfg(feature = "llm-gemini")]
#[tokio::test]
async fn p3_05_signed_batch_fails_before_handoff_when_protocol_state_is_missing_or_invalid() {
    use crate::agent_runner::{ModelTurnRequest, RunnerMessage};
    use crate::providers::adapter::ToolDefinition;
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = configured_model(
        Api::Gemini,
        format!("http://{}", socket.local_addr().unwrap()),
        "gemini-3-flash-preview",
        Default::default(),
    );
    let definition = ToolDefinition::new(
        "read",
        "Read a counter",
        json!({"type":"object"}),
        "builtin",
    )
    .unwrap();
    for (signature, accepted) in [
        (Some("c2ln"), true),
        (None, false),
        (Some("!"), false),
        (Some(""), false),
    ] {
        let request = ModelTurnRequest {
            messages: vec![RunnerMessage::User("read".into())],
            tools: vec![definition.clone()],
            tool_choice: None,
        };
        let peer = async {
            let (mut stream, _) = accept(&socket).await;
            let mut part = json!({"functionCall":{"name":"read","id":"c1","args":{}}});
            if let Some(value) = signature {
                part["thoughtSignature"] = json!(value);
            }
            let frame = sse(
                json!({"candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP"}]}),
            );
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frame}", frame.len()).as_bytes()).await.unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(llm.generate_turn(request), peer)
        })
        .await
        .unwrap();
        if accepted {
            assert_eq!(result.unwrap().tool_calls.len(), 1);
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("protocol signature")
            );
        }
    }
}
