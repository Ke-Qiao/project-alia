use super::RouterInput;
use super::jev::{JevDecision, JevError};
use rig_reqwest::reqwest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct MagpieDecisions {
    client: reqwest::Client,
    endpoint: String,
}

impl MagpieDecisions {
    pub(super) fn new(base_url: &str) -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()?,
            endpoint: format!("{}/decisions", base_url.trim_end_matches('/')),
        })
    }

    pub(super) async fn decide(
        &self,
        model: &str,
        expected: &str,
        state: Value,
        criteria: BTreeMap<String, Option<Value>>,
        instructions: &str,
        input: &RouterInput,
    ) -> Result<JevDecision, JevError> {
        let choices: Vec<_> = criteria
            .iter()
            .map(|(value, description)| json!({ "value": value, "description": description }))
            .collect();
        // Match the actual minor role, including when a brief edit leaves the original work in force.
        let instructions = format!("{instructions}\n按 user_text 要求交付的完整结果分流。若同一任务里有用户更正，先应用更正并保留其余要求，然后评估整个任务。minor 的职责是用一到三句话处理轻量请求。若用户要求分别分析多个方案的利弊并据此作取舍，或串联多个分析步骤给出建议，选择可用的 major_llm。只改一个条件不会自动升降级；若更正取消了分析要求，则按简化后的任务判断。");
        let body = json!({
            "model": model,
            "input": [{"role": "user", "content": [{"type": "input_json", "data": state}]}],
            "questions": [{"type":"choice", "name":"route", "instructions":instructions, "choices":choices}]
        });
        let mut response = self
            .client
            .post(&self.endpoint)
            .json(&body)
            .send()
            .await
            .map_err(|_| JevError::Transport)?;
        if !response.status().is_success() {
            return Err(JevError::Transport);
        }
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|id| id.to_str().ok())
            .filter(|id| {
                id.starts_with("req_")
                    && id.len() <= 96
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
            .map(str::to_owned);
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| JevError::Transport)? {
            if bytes.len() + chunk.len() > 128 * 1024 {
                return Err(JevError::InvalidResponse);
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut decision = decode(&bytes, expected, &criteria, input)?;
        decision.provider_request_id = request_id;
        Ok(decision)
    }
}

#[derive(Deserialize)]
struct Decision {
    model: String,
    answers: [Choice; 1],
    usage: Usage,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: u64,
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Choice {
    r#type: String,
    name: String,
    choice: String,
    confidence: f64,
    probabilities: Vec<Probability>,
}

#[derive(Deserialize)]
struct Probability {
    value: String,
    probability: f64,
}

fn decode(
    bytes: &[u8],
    expected: &str,
    criteria: &BTreeMap<String, Option<Value>>,
    input: &RouterInput,
) -> Result<JevDecision, JevError> {
    let response: Decision =
        serde_json::from_slice(bytes).map_err(|_| JevError::InvalidResponse)?;
    if response.model != expected {
        return Err(JevError::ModelMismatch);
    }
    let [answer] = response.answers;
    if answer.r#type != "choice"
        || answer.name != "route"
        || !(0.0..=1.0).contains(&answer.confidence)
        || !criteria.contains_key(&answer.choice)
    {
        return Err(JevError::InvalidResponse);
    }
    let mut probabilities = BTreeMap::new();
    for option in answer.probabilities {
        if !criteria.contains_key(&option.value)
            || !(0.0..=1.0).contains(&option.probability)
            || probabilities
                .insert(option.value, option.probability)
                .is_some()
        {
            return Err(JevError::InvalidResponse);
        }
    }
    if probabilities.len() != criteria.len()
        || (probabilities.values().sum::<f64>() - 1.0).abs() > 0.025
        || probabilities
            .values()
            .any(|prob| *prob > probabilities[&answer.choice])
    {
        return Err(JevError::InvalidResponse);
    }
    let skill_name = if let Some(index) = answer.choice.strip_prefix("skill_") {
        Some(
            index
                .parse::<usize>()
                .ok()
                .and_then(|index| input.available_skills.get(index))
                .ok_or(JevError::InvalidResponse)?
                .name
                .clone(),
        )
    } else {
        None
    };
    Ok(JevDecision {
        provider_request_id: None,
        choice: answer.choice,
        skill_name,
        confidence: answer.confidence,
        probabilities,
        model: response.model,
        input_tokens: response.usage.input_tokens,
        output_tokens: response.usage.output_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::interaction::routing::{DecisionRouter, RouterConfig, RouterService};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn only_the_official_provider_is_admitted_and_a_stalled_gateway_is_not_retried() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        for wrong in ["auto/gpt-6-luna", "codex/gpt-6-luna", "gpt-6-luna"] {
            assert!(DecisionRouter::magpie(&base, wrong, "gpt-6-luna").is_err());
        }
        assert!(
            DecisionRouter::magpie(
                "https://upstream.invalid/v1",
                "openai/gpt-6-luna",
                "gpt-6-luna"
            )
            .is_err()
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let peer = axum::Router::new().route(
            "/v1/decisions",
            axum::routing::post(move || {
                observed.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<axum::http::StatusCode>()
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, peer).await.unwrap() });
        let router = RouterService::new(
            RouterConfig {
                timeout_sec: 1,
                minor_llm_enabled: true,
                major_llm_enabled: true,
            },
            None,
        )
        .unwrap()
        .with_decision_model(Some(Arc::new(
            DecisionRouter::magpie(&base, "openai/gpt-6-luna", "gpt-6-luna").unwrap(),
        )));
        let input = RouterInput {
            text: "你好".into(),
            user_id: uuid::Uuid::nil(),
            conversation_context: vec![],
            available_skills: vec![],
            assistant_name: "Alia".into(),
        };
        let observation = router.route_observed(&input).await.unwrap().observation;
        server.abort();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(observation.fallback_reason, Some("deadline_exceeded"));
        assert!(observation.model.is_none());
        assert!(observation.provider_request_id.is_none());
    }

    #[test]
    fn refusals_unknown_or_duplicate_options_and_another_model_are_not_decisions() {
        let input = RouterInput {
            text: "你好".into(),
            conversation_context: vec![],
            assistant_name: "Alia".into(),
            user_id: uuid::Uuid::nil(),
            available_skills: vec![],
        };
        let criteria = BTreeMap::from([("minor_llm".into(), None), ("major_llm".into(), None)]);
        let body = json!({"model":"gpt-6-luna","answers":[{"type":"choice","name":"route","choice":"minor_llm","confidence":0.96,"probabilities":[{"value":"minor_llm","probability":0.98},{"value":"major_llm","probability":0.02}]}],"usage":{"input_tokens":147,"output_tokens":0}});
        let read =
            |body: &Value| decode(body.to_string().as_bytes(), "gpt-6-luna", &criteria, &input);
        assert_eq!(read(&body).unwrap().output_tokens, 0);
        for (path, value, expected) in [
            (
                "/model",
                json!("openai/gpt-6-luna"),
                JevError::ModelMismatch,
            ),
            (
                "/answers/0/type",
                json!("refusal"),
                JevError::InvalidResponse,
            ),
            (
                "/answers/0/choice",
                json!("unoffered_skill"),
                JevError::InvalidResponse,
            ),
            (
                "/answers/0/probabilities/1/value",
                json!("minor_llm"),
                JevError::InvalidResponse,
            ),
            (
                "/usage/output_tokens",
                Value::Null,
                JevError::InvalidResponse,
            ),
        ] {
            let mut invalid = body.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            assert_eq!(read(&invalid).unwrap_err(), expected, "{path}");
        }
    }
}
