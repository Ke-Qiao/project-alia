//! Admin graph authoring. The saved draft is always the server's publication
//! input. Clients cannot post an executable plan, capabilities, or historical data.
use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::deployment::{operate, report};
pub use crate::deployment::GraphVersion;
use crate::{
    auth::AuthUser,
    config::{DeploymentConfig, LlmProfileKind},
    deployment::{DeploymentManager, GraphDraft, GraphPublication},
    error::{AppError, ErrorResponse, Result},
    graph::{self, CompiledGraph, Diagnostic, GraphDefinition, Layout, NodeSpec, Replacement},
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveGraph {
    pub expected_version: u64,
    pub expected_revision: u64,
    pub graph: GraphDefinition,
    pub layout: Layout,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewGraph {
    pub expected_version: u64,
    pub expected_revision: u64,
    pub rollback_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishGraph {
    pub expected_version: u64,
    pub expected_revision: u64,
    pub rollback_version: Option<u64>,
    pub preview_digest: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceGraph {
    pub expected_version: u64,
    pub graph: GraphDefinition,
    pub selected: Vec<String>,
    pub target: String,
}

#[derive(Serialize, ToSchema)]
pub struct GraphWorkspace {
    pub version: u64,
    pub revision: u64,
    pub graph: GraphDefinition,
    pub layout: Layout,
    pub active: GraphVersion,
    pub live: Option<GraphVersion>,
    pub history: Vec<GraphVersion>,
    pub catalog: Vec<NodeSpec>,
    pub templates: BTreeMap<String, GraphDefinition>,
    pub profiles: Vec<String>,
    pub live_profiles: Vec<String>,
    pub enabled_profiles: Vec<String>,
    pub can_simplify: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub plan: Option<CompiledGraph>,
    pub preview_digest: Option<String>,
}

fn conflict() -> AppError {
    AppError::Conflict("deployment, draft or preview changed; reload and preview again".into())
}

fn decode<T>(payload: std::result::Result<Json<T>, JsonRejection>) -> Result<T> {
    payload.map(|Json(v)| v).map_err(|error| {
        // Deserializer error strings may contain untrusted values.
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            AppError::Validation("graph request exceeds 256 KiB".into())
        } else {
            AppError::Validation("malformed graph request or unexpected field".into())
        }
    })
}

fn checked(
    manager: &DeploymentManager,
    version: u64,
    revision: u64,
) -> Result<(DeploymentConfig, GraphPublication, GraphDraft)> {
    let state = manager.graph_state().map_err(report)?;
    if state.0.version != version || state.2.revision != revision {
        return Err(conflict());
    }
    Ok(state)
}

fn workspace(
    config: &DeploymentConfig,
    graphs: GraphPublication,
    draft: GraphDraft,
) -> GraphWorkspace {
    let mut definition = draft.graph;
    if config.version != draft.version {
        definition.confirmed = false;
    }
    let (plan, diagnostics) = match graph::compile(&definition, config) {
        Ok(plan) => (Some(plan), vec![]),
        Err(errors) => (None, errors),
    };
    GraphWorkspace {
        version: config.version,
        revision: draft.revision,
        graph: definition,
        layout: draft.layout,
        active: graphs.active,
        live: graphs.live,
        history: graphs.history,
        catalog: graph::catalog(),
        templates: graph::templates(config),
        profiles: config
            .profiles
            .iter()
            .filter(|(id, p)| {
                p.kind == LlmProfileKind::Chat
                    && config.allows(id, "conversation")
                    && config.autoflow.policies.get(*id).is_none_or(|p| {
                        !p.require_evidence || config.chat_candidates().contains(id)
                    })
            })
            .map(|(id, _)| id.clone())
            .collect(),
        live_profiles: config.live_candidates(),
        enabled_profiles: config.chat_candidates(),
        can_simplify: plan
            .as_ref()
            .is_some_and(|p| graph::can_simplify(p, config)),
        plan,
        diagnostics,
        preview_digest: None,
    }
}

fn load(manager: &DeploymentManager) -> Result<GraphWorkspace> {
    let (config, graphs, draft) = manager.graph_state().map_err(report)?;
    Ok(workspace(&config, graphs, draft))
}

fn preview(
    manager: &DeploymentManager,
    actor: uuid::Uuid,
    input: PreviewGraph,
    publish_digest: Option<String>,
) -> Result<GraphWorkspace> {
    let (config, graphs, draft) =
        checked(manager, input.expected_version, input.expected_revision)?;
    let chosen = if let Some(v) = input.rollback_version {
        let item = graphs
            .history
            .iter()
            .find(|item| item.version == v)
            .ok_or_else(|| AppError::Validation("unknown published graph version".into()))?;
        let mut graph = item.graph.clone();
        // Unbound nodes follow today's conversation profile. The archived
        // plan can still point to an available but no longer selected profile.
        if graph.confirmed
            && let Ok(plan) = graph::compile(&graph, &config)
            && (plan.mode == "composite" || plan.steps.contains_key("journal"))
            && (item.conversion_destination.is_none()
                || GraphVersion::destination(&config, &plan)? != item.conversion_destination)
        {
            graph.confirmed = false;
        }
        GraphDraft {
            version: config.version,
            revision: draft.revision,
            graph,
            layout: item.layout.clone(),
        }
    } else {
        draft.clone()
    };
    // Rebuild from the graph only, with today's deployment, even on rollback.
    let mut result = workspace(&config, graphs, chosen);
    if let Some(plan) = &result.plan
        && let Some(gap) = graph::required_gap(&config, plan)
    {
        result.diagnostics.push(gap);
        result.plan = None;
    }
    if let Some(plan) = &result.plan
        && plan.mode != "live"
        && let Some((kind, _)) = plan.bindings.iter().find(|(_, binding)| {
            binding
                .candidates
                .iter()
                .all(|id| crate::bootstrap::factory::create_llm(&config, id).is_err())
        })
    {
        result.diagnostics.push(Diagnostic {
            code: "binding_unavailable".into(),
            path: plan
                .steps
                .get(kind)
                .cloned()
                .unwrap_or_else(|| "graph".into()),
            port: "profile".into(),
            expected: "可初始化的部署".into(),
            actual: "部署不可用".into(),
            fix: "请检查服务端凭据和协议能力，或更换部署引用".into(),
        });
        result.plan = None;
    }
    if let Some(plan) = &result.plan {
        // Scope the receipt to the authenticated editor and process. A restart,
        // layout edit or binding change requires a new preview, even if two
        // layouts compile to the same plan.
        let bytes = serde_json::to_vec(&(
            manager.preview_nonce,
            actor,
            config.version,
            draft.revision,
            input.rollback_version,
            &result.graph,
            &result.layout,
            plan,
        ))
        .map_err(|_| AppError::Unavailable("graph preview unavailable"))?;
        result.preview_digest = Some(format!("{:x}", Sha256::digest(bytes)));
    }
    if let Some(supplied) = publish_digest {
        let plan = result
            .plan
            .ok_or_else(|| AppError::Validation("graph failed compilation".into()))?;
        if result.preview_digest.as_deref() != Some(supplied.as_str()) {
            return Err(conflict());
        }
        manager
            .publish_graph(
                &config,
                &draft,
                GraphVersion {
                    version: config.version.checked_add(1).ok_or_else(conflict)?,
                    conversion_destination: GraphVersion::destination(&config, &plan)?,
                    graph: result.graph,
                    layout: result.layout,
                    plan,
                },
            )
            .map_err(report)?;
        return load(manager);
    }
    Ok(result)
}

#[utoipa::path(get, path="/api/v1/graphs",tag="settings",security(("bearer"=[])),
    responses((status=200,body=GraphWorkspace),(status=401,body=ErrorResponse),
        (status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_graphs(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
) -> Result<Json<GraphWorkspace>> {
    operate(state, auth, headers, load).await
}

#[utoipa::path(put,path="/api/v1/graphs",tag="settings",security(("bearer"=[])),request_body=SaveGraph,
    responses((status=200,body=GraphWorkspace),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),
        (status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn save_graph(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    payload: std::result::Result<Json<SaveGraph>, JsonRejection>,
) -> Result<Json<GraphWorkspace>> {
    let body = decode(payload)?;
    operate(state, auth, headers, move |manager| {
        let (config, graphs, draft) =
            checked(manager, body.expected_version, body.expected_revision)?;
        graph::validate_draft(&body.graph, &body.layout).map_err(|_| {
            AppError::Validation("graph or layout violates draft storage limits".into())
        })?;
        let next = GraphDraft {
            version: config.version,
            revision: draft.revision.checked_add(1).ok_or_else(conflict)?,
            graph: body.graph,
            layout: body.layout,
        };
        manager.save_graph(&config, &draft, &next).map_err(report)?;
        Ok(workspace(&config, graphs, next))
    })
    .await
}

#[utoipa::path(post,path="/api/v1/graphs/preview",tag="settings",security(("bearer"=[])),request_body=PreviewGraph,
    responses((status=200,body=GraphWorkspace),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),
        (status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn preview_graph(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    payload: std::result::Result<Json<PreviewGraph>, JsonRejection>,
) -> Result<Json<GraphWorkspace>> {
    let body = decode(payload)?;
    let actor = auth.id;
    operate(state, auth, headers, move |manager| {
        preview(manager, actor, body, None)
    })
    .await
}

#[utoipa::path(post,path="/api/v1/graphs/publish",tag="settings",security(("bearer"=[])),request_body=PublishGraph,
    responses((status=200,body=GraphWorkspace),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),
        (status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn publish_graph(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    payload: std::result::Result<Json<PublishGraph>, JsonRejection>,
) -> Result<Json<GraphWorkspace>> {
    let body = decode(payload)?;
    let actor = auth.id;
    operate(state, auth, headers, move |manager| {
        preview(
            manager,
            actor,
            PreviewGraph {
                expected_version: body.expected_version,
                expected_revision: body.expected_revision,
                rollback_version: body.rollback_version,
            },
            Some(body.preview_digest),
        )
    })
    .await
}

#[utoipa::path(post,path="/api/v1/graphs/replace",tag="settings",security(("bearer"=[])),request_body=ReplaceGraph,
    responses((status=200,body=Replacement),(status=400,body=ErrorResponse),(status=401,body=ErrorResponse),
        (status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn replace_graph(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    payload: std::result::Result<Json<ReplaceGraph>, JsonRejection>,
) -> Result<Json<Replacement>> {
    let body = decode(payload)?;
    operate(state, auth, headers, move |manager| {
        let (config, _, _) = manager.graph_state().map_err(report)?;
        if body.expected_version != config.version {
            return Err(conflict());
        }
        if body.selected.len() > 128
            || body.selected.iter().any(|id| id.len() > 128)
            || !matches!(body.target.as_str(), "native" | "composite" | "answer")
        {
            return Err(AppError::Validation("invalid replacement selection".into()));
        }
        graph::validate_draft(&body.graph, &Layout::default())
            .map_err(|_| AppError::Validation("invalid replacement source".into()))?;
        Ok(graph::replacement(
            &body.graph,
            &body.selected,
            &body.target,
            &config,
        ))
    })
    .await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/graphs", get(get_graphs).put(save_graph))
        .route("/graphs/preview", post(preview_graph))
        .route("/graphs/publish", post(publish_graph))
        .route("/graphs/replace", post(replace_graph))
        .layer(DefaultBodyLimit::max(256 * 1024))
}
