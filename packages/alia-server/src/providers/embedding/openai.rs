//! OpenAI embeddings. A client owns one vector space for its entire lifetime.

use std::time::Duration;

use anyhow::Context;
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::config::{LlmProfileSection, LlmProviderProfileRef, OpenAiProviderSection};
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::Credential;
use crate::providers::adapter::{
    EmbeddingAdapter, EmbeddingProfile, EmbeddingVector, ProfiledEmbeddings, embedding_text_digest,
};

/// OpenAI embedding request
#[derive(Debug, Serialize)]
struct EmbedRequest {
    model: String,
    input: Vec<String>,
    dimensions: usize,
}

/// OpenAI embedding response
#[derive(Debug, Deserialize)]
struct EmbedResponse {
    data: Vec<EmbeddingData>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingData {
    index: usize,
    embedding: Vec<f32>,
}

/// OpenAI embedding adapter
pub struct OpenAiEmbedding {
    client: Client,
    request_timeout: Duration,
    profile: EmbeddingProfile,
    credential: Credential,
}

impl OpenAiEmbedding {
    pub fn new(
        id: &str,
        profile: &LlmProfileSection,
        provider: &OpenAiProviderSection,
    ) -> anyhow::Result<Self> {
        let source = LlmProviderProfileRef::OpenAi(provider);
        crate::config::validate_provider(
            &format!("deployment.providers.{}", profile.provider),
            source,
        )?;
        crate::config::validate_profile(&format!("deployment.profiles.{id}"), profile, source)?;
        Ok(Self {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()?,
            request_timeout: Duration::from_secs(30),
            profile: EmbeddingProfile::openai(profile, provider)?,
            credential: Credential::resolve(&provider.credential_env).with_context(|| {
                format!("deployment.providers.{}.credential_env", profile.provider)
            })?,
        })
    }
}

#[async_trait]
impl ModuleLifecycle for OpenAiEmbedding {
    fn name(&self) -> &'static str {
        "openai_embedding"
    }

    async fn health_check(&self) -> ModuleHealth {
        if self.credential.check().is_err() {
            ModuleHealth::Unhealthy("embedding credential unavailable".into())
        } else {
            ModuleHealth::Healthy
        }
    }
}

#[async_trait]
impl EmbeddingAdapter for OpenAiEmbedding {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(self
            .embed_profiled(texts)
            .await?
            .map(|batch| {
                batch
                    .vectors
                    .into_iter()
                    .map(|vector| vector.values)
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn embed_profiled(&self, texts: &[String]) -> anyhow::Result<Option<ProfiledEmbeddings>> {
        if texts.is_empty() {
            return Ok(None);
        }

        self.credential.check()?;
        let profile = &self.profile;
        let request = EmbedRequest {
            model: profile.model.clone(),
            input: texts.to_vec(),
            dimensions: profile.dimensions,
        };
        let mut builder = self
            .client
            .post(format!("{}/embeddings", profile.endpoint))
            .timeout(self.request_timeout);
        if !self.credential.value.is_empty() {
            builder = builder.bearer_auth(&self.credential.value);
        }
        let response = builder.json(&request).send().await?;
        anyhow::ensure!(
            response.status().is_success(),
            "embedding request failed ({})",
            response.status()
        );
        let mut embed_response: EmbedResponse = response.json().await?;
        self.credential.check()?;
        anyhow::ensure!(
            embed_response
                .model
                .as_ref()
                .is_none_or(|model| model == &profile.model),
            "embedding response model differs from request profile"
        );
        anyhow::ensure!(
            embed_response.data.len() == texts.len(),
            "embedding result count differs from request"
        );
        embed_response.data.sort_by_key(|row| row.index);
        let vectors = embed_response
            .data
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                anyhow::ensure!(
                    row.index == index,
                    "embedding indexes are missing or duplicated"
                );
                let vector = EmbeddingVector {
                    input_digest: embedding_text_digest(&texts[index]),
                    values: row.embedding,
                };
                vector.validate(profile)?;
                Ok(vector)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(ProfiledEmbeddings {
            profile: profile.clone(),
            vectors,
        }))
    }

    async fn embedding_profile(&self) -> anyhow::Result<Option<EmbeddingProfile>> {
        Ok(Some(self.profile.clone()))
    }

    fn dimension(&self) -> usize {
        self.profile.dimensions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, routing::post};
    use axum::{
        body::{Body, Bytes},
        response::{IntoResponse, Response},
    };
    use futures::StreamExt;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{Mutex, Notify};
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, Default)]
    struct Endpoint {
        entered: Arc<Notify>,
        release: Arc<Notify>,
        requests: Arc<Mutex<Vec<Value>>>,
        hold: bool,
    }
    fn build(endpoint: &str, model: &str, dimensions: usize) -> anyhow::Result<OpenAiEmbedding> {
        OpenAiEmbedding::new(
            "embedding",
            &LlmProfileSection {
                kind: crate::config::LlmProfileKind::Embedding,
                provider: "local".to_owned(),
                model: model.to_owned(),
                request: Default::default(),
                combinations: Vec::new(),
                provider_specific: Default::default(),
                dimensions: Some(dimensions),
            },
            &OpenAiProviderSection {
                base_url: endpoint.to_owned(),
                ..Default::default()
            },
        )
    }

    async fn response(State(state): State<Endpoint>, Json(request): Json<Value>) -> Response {
        state.requests.lock().await.push(request.clone());
        state.entered.notify_one();
        if request["input"][0].as_str() == Some("held body") {
            let body = futures::stream::once(async {
                Ok::<_, std::convert::Infallible>(Bytes::from_static(b"{"))
            })
            .chain(futures::stream::once(async move {
                state.release.notified().await;
                Ok::<_, std::convert::Infallible>(Bytes::from_static(b"}"))
            }));
            return Body::from_stream(body).into_response();
        }
        if state.hold {
            state.release.notified().await;
        }
        let dimensions = request["dimensions"].as_u64().unwrap_or(3) as usize;
        let mut data = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, _)| json!({"index":index,"embedding":vec![(index+1) as f32;dimensions]}))
            .collect::<Vec<_>>();
        let mut model = request["model"].clone();
        match request["input"][0].as_str().unwrap() {
            "wrong model" => model = json!("a different model"),
            "wrong dimensions" => data[0]["embedding"] = json!([1.0, 1.0]),
            "zero vector" => data[0]["embedding"] = json!(vec![0.0; dimensions]),
            "duplicate index" => data[1]["index"] = json!(0),
            "missing result" => {
                data.pop();
            }
            _ => {}
        }
        data.reverse();
        Json(json!({"model":model,"data":data})).into_response()
    }
    async fn server(state: Endpoint) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let child = stop.clone();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/embeddings", post(response))
                    .with_state(state),
            )
            .with_graceful_shutdown(child.cancelled_owned())
            .await
            .unwrap();
        });
        (format!("http://{address}"), stop, task)
    }
    fn adapter(endpoint: &str) -> Arc<OpenAiEmbedding> {
        Arc::new(build(endpoint, "vector-a", 3).unwrap())
    }

    #[tokio::test]
    async fn interleaved_clients_have_distinct_immutable_vector_spaces() {
        let endpoint = Endpoint {
            hold: true,
            ..Default::default()
        };
        let (url, stop, server) = server(endpoint.clone()).await;
        let adapter = adapter(&url);
        let worker = adapter.clone();
        let request = tokio::spawn(async move {
            worker
                .embed_profiled(&["first input".into(), "second input".into()])
                .await
                .unwrap()
                .unwrap()
        });
        tokio::time::timeout(Duration::from_secs(2), endpoint.entered.notified())
            .await
            .unwrap();
        let next = build(&url, "vector-b", 4).unwrap();
        let original = adapter.embedding_profile().await.unwrap().unwrap();
        let preview = next.embedding_profile().await.unwrap().unwrap();
        assert_eq!(preview.dimensions, 4);
        assert_eq!(original.dimensions, 3);
        endpoint.release.notify_one();
        let batch = request.await.unwrap();
        assert_eq!(batch.profile.model, "vector-a");
        assert_eq!(batch.profile.dimensions, 3);
        assert_ne!(batch.profile.id().unwrap(), preview.id().unwrap());
        assert_eq!(
            batch.vectors[0].input_digest,
            embedding_text_digest("first input")
        );
        assert_eq!(batch.vectors[0].values, vec![1.0; 3]);
        assert_eq!(
            batch.vectors[1].input_digest,
            embedding_text_digest("second input")
        );
        assert_eq!(batch.vectors[1].values, vec![2.0; 3]);
        assert_eq!(endpoint.requests.lock().await[0]["model"], "vector-a");
        assert_eq!(
            adapter.embedding_profile().await.unwrap().unwrap(),
            original
        );
        endpoint.release.notify_one();
        let second = next.embed_profiled(&["new".into()]).await.unwrap().unwrap();
        assert_eq!(second.profile, preview);
        assert_eq!(second.vectors[0].values, vec![1.0; 4]);
        assert_eq!(endpoint.requests.lock().await[1]["model"], "vector-b");
        stop.cancel();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_provider_replies_never_acquire_a_profile() {
        let (url, stop, server) = server(Endpoint::default()).await;
        let adapter = adapter(&url);
        for input in [
            "wrong model",
            "wrong dimensions",
            "zero vector",
            "duplicate index",
            "missing result",
        ] {
            assert!(
                adapter
                    .embed_profiled(&[input.into(), "second".into()])
                    .await
                    .is_err(),
                "{input}"
            );
        }
        stop.cancel();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn total_request_deadline_covers_a_stalled_body_and_next_request_recovers() {
        let endpoint = Endpoint::default();
        let (url, stop, server) = server(endpoint.clone()).await;
        let mut adapter = adapter(&url);
        Arc::get_mut(&mut adapter).unwrap().request_timeout = Duration::from_millis(100);
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            adapter.embed_profiled(&["held body".into()]),
        )
        .await
        .expect("the request must reach its own total deadline")
        .unwrap_err();
        assert!(
            error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        );
        endpoint.release.notify_one();
        let next = adapter
            .embed_profiled(&["next request".into()])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.vectors.len(), 1);
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn descriptor_binds_protocol_endpoint_model_and_dimensions_without_secrets() {
        let first = build("http://127.0.0.1:1234/v1", "vector-a", 3).unwrap();
        let id = first.profile.id().unwrap();
        for second in [
            build("http://127.0.0.1:1235/v1", "vector-a", 3),
            build("http://127.0.0.1:1234/v1", "vector-b", 3),
            build("http://127.0.0.1:1234/v1", "vector-a", 4),
        ] {
            assert_ne!(id, second.unwrap().profile.id().unwrap());
        }
        let mut altered = first.profile.clone();
        altered.revision = "other-protocol".into();
        assert_ne!(id, altered.id().unwrap());
        assert!(build("https://user:secret@example.test?key=secret", "vector-a", 3).is_err());
        assert!(build("http://127.0.0.1:1234/v1", "vector-a", 0).is_err());
        assert!(build("http://127.0.0.1:1234/v1", "vector-a", 16_001).is_err());
    }
}
