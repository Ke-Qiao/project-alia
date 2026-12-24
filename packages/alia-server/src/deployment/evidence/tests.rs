use super::*;
use crate::config::{GeminiProviderSection, LlmProviderProfileSection, ServerConfig};
use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Redirect},
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const NOW: i64 = 1_800_000_000;
fn fixture(a: &str, b: &str) -> DeploymentConfig {
    let server: ServerConfig =
        toml::from_str(include_str!("../../../../../config/server.example.toml")).unwrap();
    let mut config = server.deployment;
    for (id, endpoint) in [("a", a), ("b", b)] {
        config.providers.insert(
            id.to_owned(),
            LlmProviderProfileSection::Gemini(GeminiProviderSection {
                base_url: endpoint.to_owned(),
                ..Default::default()
            }),
        );
        let mut profile = config.profiles["chat"].clone();
        profile.model = "same-1".into();
        profile.provider = id.into();
        profile.combinations = vec!["text".into(), "multimodal".into()];
        config.profiles.insert(id.into(), profile);
        let policy = config.autoflow.policies.entry(id.into()).or_default();
        policy.revision = "r1".into();
        policy.gateway_revision = "v1".into();
        policy.inputs = vec!["image".into(), "audio".into(), "mixed".into(), "pdf".into()];
    }
    config
}

#[test]
fn p0_08_evidence_is_exact_and_expiry_or_remapping_is_local() {
    let mut config = fixture("http://127.0.0.1:10101", "http://127.0.0.1:10102");
    for (id, combination) in [("a", "text"), ("a", "image"), ("a", "audio"), ("b", "text")] {
        config.evidence.push(
            record(
                &config,
                id,
                combination,
                Source::TrustedAdapter,
                State::Confirmed,
                NOW + 60,
            )
            .unwrap(),
        );
    }
    assert_eq!(status(&config, "b", "image", NOW), State::Declared);
    assert_eq!(status(&config, "a", "video", NOW), State::Unknown);
    assert_eq!(status(&config, "a", "mixed", NOW), State::Declared);
    assert!(confirmed(&config, "a", "image", NOW + 59));
    assert!(!confirmed(&config, "a", "image", NOW + 60));
    assert!(offer(&config, "a", "image", NOW).unwrap().is_none());
    let mut moved = config.clone();
    moved
        .providers
        .insert("a".into(), moved.providers["b"].clone());
    assert!(!confirmed(&moved, "a", "text", NOW));
    assert!(confirmed(&moved, "b", "text", NOW));
    let mut account = config.clone();
    let LlmProviderProfileSection::Gemini(p) = account.providers.get_mut("a").unwrap() else {
        unreachable!()
    };
    p.credential_env = "ALIA_MODEL_TEST_REFERENCE".into();
    assert!(!confirmed(&account, "a", "text", NOW));
    for gateway in [true, false] {
        let mut changed = config.clone();
        let policy = changed.autoflow.policies.get_mut("a").unwrap();
        if gateway {
            policy.gateway_revision = "v2".into()
        } else {
            policy.revision = "r2".into()
        }
        assert!(!confirmed(&changed, "a", "text", NOW));
        assert!(!confirmed(&changed, "a", "image", NOW));
        assert!(confirmed(&changed, "b", "text", NOW));
    }
    config.evidence.push(
        record(
            &config,
            "a",
            "mixed",
            Source::Declaration,
            State::Confirmed,
            NOW + 120,
        )
        .unwrap(),
    );
    assert!(!confirmed(&config, "a", "mixed", NOW));
    config.evidence.push(
        record(
            &config,
            "a",
            "mixed",
            Source::TrustedAdapter,
            State::Unsupported,
            NOW + 120,
        )
        .unwrap(),
    );
    assert_eq!(status(&config, "a", "mixed", NOW), State::Unsupported);
    assert!(offer(&config, "a", "mixed", NOW).unwrap().is_none());
}

type Calls = Arc<Mutex<Vec<Value>>>;
async fn endpoint(
    mode: Arc<AtomicUsize>,
    redirect: String,
) -> (String, Calls, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let calls = Calls::default();
    let observed = Arc::clone(&calls);
    let router = Router::new().fallback(move |Json(body):Json<Value>| {
        let (calls,mode,redirect) = (Arc::clone(&observed),Arc::clone(&mode),redirect.clone());
        async move {
            let answer = if body["contents"][0]["parts"].as_array().unwrap().len() == 3 { "image,audio" } else { "OK" };
            calls.lock().unwrap().push(body);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            match mode.load(Ordering::SeqCst) {
                1 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                2 => Redirect::temporary(&redirect).into_response(),
                3 => Json(json!({"candidates":[{"content":{"role":"model","parts":[{"text":"I support all combinations"}]},"finishReason":"STOP"}]})).into_response(),
                _ => Json(json!({"candidates":[{"content":{"role":"model","parts":[{"text":answer}]},"finishReason":"STOP"}]})).into_response(),
            }
        }
    });
    (
        endpoint,
        calls,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    )
}

#[tokio::test]
async fn p0_08_one_approved_mixed_call_zero_unapproved_and_no_cross_endpoint_redirect() {
    let mode = Arc::new(AtomicUsize::new(0));
    let (b, second, b_job) = endpoint(Arc::default(), String::new()).await;
    let (a, first, a_job) = endpoint(mode.clone(), b.clone()).await;
    let mut config = fixture(&a, &b);
    let registry = ProbeRegistry::default();
    let approved = |id, combination| {
        offer(&config, id, combination, NOW)
            .unwrap()
            .unwrap()
            .approval
    };
    // A positive control on each listener precedes all zero-delta checks.
    let prepared = approved("b", "text");
    let text = registry
        .verify(&config, "b", "text", &prepared, NOW)
        .await
        .unwrap();
    let approved_a = approved("a", "mixed");
    let jobs = (0..12).map(|_| registry.verify(&config, "a", "mixed", &approved_a, NOW));
    let outcomes = futures::future::join_all(jobs).await;
    let mixed = outcomes[0].as_ref().unwrap().clone();
    assert!(
        outcomes
            .iter()
            .all(|result| result.as_ref().unwrap() == &mixed)
    );
    assert_eq!(registry.accounting(), (2, 0.0, 2));
    {
        let received = first.lock().unwrap();
        assert_eq!(received.len(), 1);
        let parts = &received[0]["contents"][0]["parts"];
        assert_eq!(parts.as_array().unwrap().len(), 3);
        assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[2]["inlineData"]["mimeType"], "audio/wav");
    }
    assert_eq!(second.lock().unwrap().len(), 1);
    config.evidence.extend([mixed, text]);
    assert!(
        registry
            .verify(&config, "a", "mixed", &approved_a, NOW)
            .await
            .is_err()
    );
    assert!(
        registry
            .verify(&config, "b", "mixed", &approved_a, NOW)
            .await
            .is_err()
    );
    assert!(
        registry
            .verify(&config, "a", "text", "", NOW)
            .await
            .is_err()
    );
    assert_eq!(registry.accounting().0, 2);
    assert_eq!(first.lock().unwrap().len(), 1);
    assert_eq!(second.lock().unwrap().len(), 1);

    let approved_pdf = offer(&config, "a", "pdf", NOW).unwrap().unwrap().approval;
    let approved_audio = offer(&config, "a", "audio", NOW).unwrap().unwrap().approval;
    mode.store(1, Ordering::SeqCst);
    assert!(
        registry
            .verify(&config, "a", "pdf", &approved_pdf, NOW)
            .await
            .is_err()
    );
    assert!(
        registry
            .verify(&config, "a", "audio", &approved_audio, NOW + 1)
            .await
            .is_err()
    );
    assert_eq!(first.lock().unwrap().len(), 2);
    assert!(confirmed(&config, "a", "mixed", NOW + 1));
    assert!(confirmed(&config, "b", "text", NOW + 1));
    assert_eq!(status(&config, "a", "pdf", NOW + 1), State::Declared);
    mode.store(2, Ordering::SeqCst);
    assert!(
        registry
            .verify(&config, "a", "audio", &approved_audio, NOW + 31)
            .await
            .is_err()
    );
    assert_eq!(first.lock().unwrap().len(), 3);
    assert_eq!(second.lock().unwrap().len(), 1);
    assert_eq!(registry.accounting(), (4, 0.0, 4));
    eprintln!(
        "P0-08 two listeners, 12 concurrent approvals = 1 mixed request, 0 unapproved requests, 429 cooldown 30s, redirects followed 0, probe attempts 4 (4 unpriced)"
    );
    a_job.abort();
    b_job.abort();
}

#[tokio::test]
async fn p0_08_media_requires_exact_response_not_ack_or_self_report() {
    let mode = Arc::new(AtomicUsize::new(0));
    let (url, calls, job) = endpoint(mode.clone(), String::new()).await;
    let config = fixture(&url, "http://127.0.0.1:1");
    let registry = ProbeRegistry::default();
    for (kind, reply) in [("image", 0), ("mixed", 3)] {
        mode.store(reply, Ordering::SeqCst);
        let approved = offer(&config, "a", kind, NOW).unwrap().unwrap();
        assert!(
            registry
                .verify(&config, "a", kind, &approved.approval, NOW)
                .await
                .is_err()
        );
        assert_eq!(status(&config, "a", kind, NOW), State::Declared);
    }
    assert_eq!(calls.lock().unwrap().len(), 2);
    job.abort();
}
