//! Evidence-only projection. Queries are owner-scoped even for administrators,
//! in a read-only snapshot. Never pass raw events, actor strings or evidence
//! objects through the API, and never reconstruct a turn against a new graph.
use crate::{
    auth::AuthUser,
    error::{AppError, ErrorResponse, Result},
    graph::Edge,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::header,
    routing::get,
};
use chrono::{DateTime, Utc};
use sea_orm::{
    AccessMode, ConnectionTrait, DatabaseBackend::Postgres, IsolationLevel, Statement,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Serialize, ToSchema)]
pub struct GraphTurn {
    session_id: Uuid,
    turn_id: Uuid,
    version: u64,
    at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct TraceGraph {
    digest: String,
    mode: String,
    steps: BTreeMap<String, String>,
    edges: Vec<Edge>,
    entry: String,
    result: String,
}
#[derive(Serialize, ToSchema)]
pub struct GraphEvent {
    sequence: usize,
    at: DateTime<Utc>,
    phase: String,
    path: Option<String>,
    edges: Vec<String>,
    reason: Option<String>,
    elapsed_ms: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    source_ordinal: Option<u64>,
    deployment_id: Option<String>,
    model: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GraphReplay {
    version: u64,
    generation: Uuid,
    graph: TraceGraph,
    selection: Option<ReplaySelection>,
    conversion_selections: Vec<ReplaySelection>,
    events: Vec<GraphEvent>,
    presented_frames: Option<i64>,
    submitted_frames: Option<i64>,
    model_requests: Option<i64>,
    dispatched: Option<i64>,
    completed: Option<i64>,
}

/// Owner-visible facts recorded at admission. Do not deserialize the candidate
/// set, rejection map, permissions or endpoint addresses into a replay.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct ReplaySelection {
    node: String,
    selected: String,
    reason: String,
    retries: u32,
}

#[utoipa::path(get,path="/api/v1/graphs/turns",operation_id="list_graph_turns",tag="graphs",security(("bearer"=[])),
    responses((status=200,body=[GraphTurn]),(status=403,body=ErrorResponse)))]
pub async fn list_graph_turns(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<GraphTurn>>> {
    let rows=state.db.query_all(Statement::from_sql_and_values(Postgres,
        "SELECT e.session_id,e.turn_id,e.created_at,(e.payload->>'deployment_version')::bigint AS version
         FROM conversation_events e JOIN chat_sessions s ON s.id=e.session_id
         JOIN users u ON u.id::text=s.creator_id AND u.status='active'
         WHERE u.id=$1 AND e.actor='pipeline' AND e.event_type='turn_started'
           AND e.payload->>'owner_id'=s.creator_id AND e.payload->'graph' ? 'digest'
         ORDER BY e.created_at DESC,e.id DESC LIMIT 80",[auth.id.into()])).await?;
    let mut result = Vec::new();
    for row in rows {
        result.push(GraphTurn {
            session_id: row.try_get("", "session_id")?,
            turn_id: row.try_get("", "turn_id")?,
            at: row.try_get("", "created_at")?,
            version: row.try_get::<i64>("", "version")? as u64,
        });
    }
    Ok(Json(result))
}

fn event(at: DateTime<Utc>, phase: &str, path: Option<String>) -> GraphEvent {
    GraphEvent {
        sequence: 0,
        at,
        phase: phase.into(),
        path,
        edges: vec![],
        reason: None,
        elapsed_ms: None,
        input_tokens: None,
        output_tokens: None,
        source_ordinal: None,
        deployment_id: None,
        model: None,
    }
}
fn endpoint(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl TraceGraph {
    fn observe(
        &self,
        events: &mut Vec<GraphEvent>,
        at: DateTime<Utc>,
        kind: &str,
        payload: &Value,
    ) {
        let path = |key: &str| self.steps.get(key).cloned();
        let mut e = match kind {
            "turn_started" => event(
                at,
                "admitted",
                path(if self.mode == "live" {
                    "session"
                } else {
                    "turn"
                }),
            ),
            "tool_declarations" => event(at, "declared", path("scope")),
            "tool_batch" => event(at, "requested", path("scope")),
            "tool_wait" => event(at, "waiting", path("scope")),
            "tool_batch_rejected" | "tool_not_submitted" => {
                let mut e = event(at, "rejected", path("scope"));
                e.reason = Some(
                    if kind == "tool_batch_rejected" {
                        "invalid_batch"
                    } else {
                        "not_submitted"
                    }
                    .into(),
                );
                e
            }
            "tool_reused" => event(at, "reused", path("scope")),
            "tool_result" if payload["read_only"] == true => event(
                at,
                if payload["success"] == true {
                    "read_completed"
                } else {
                    "failed"
                },
                path("scope"),
            ),
            "turn_interrupted" => event(at, "interrupted", None),
            "journal_consumed" if self.steps.contains_key("journal") => {
                let mut e = event(at, "journal_consumed", path("journal"));
                e.source_ordinal = payload["source_ordinals"]
                    .as_array()
                    .and_then(|parts| parts.first())
                    .and_then(Value::as_u64);
                e
            }
            "tts_call" => event(at, "synthesis", path("tts")),
            "generation_finished"
                if matches!(
                    payload["route"].as_str(),
                    Some("cache" | "clarification" | "dialogue_notice")
                ) =>
            {
                let mut e = event(at, "skipped", None);
                e.reason = payload["route"].as_str().map(str::to_owned);
                e
            }
            "model_step" => {
                let node = payload["node_path"]
                    .as_str()
                    .filter(|p| self.steps.values().any(|v| v == p));
                let start = serde_json::from_value(payload["started_at"].clone()).unwrap_or(at);
                let mut e = event(start, "model", node.map(str::to_owned));
                e.elapsed_ms = payload["elapsed_ms"].as_u64();
                e.input_tokens = payload["input_tokens"].as_u64();
                e.output_tokens = payload["output_tokens"].as_u64();
                e.source_ordinal = payload["source_ordinal"].as_u64();
                if node.is_some() {
                    e.deployment_id = payload["deployment_id"].as_str().map(str::to_owned);
                    e.model = payload["model"].as_str().map(str::to_owned);
                }
                let terminal = match payload["terminal"].as_str() {
                    Some(
                        t @ ("completed" | "tool_proposal" | "cancelled" | "failed"
                        | "rate_limited" | "timeout"),
                    ) => t,
                    _ => "unknown",
                };
                e.reason = Some(terminal.into());
                e
            }
            _ => return,
        };
        if let Some(node) = e.path.as_deref() {
            let to = endpoint(node);
            // Tool continuations can resend the original parts. Only the first
            // request consumed the turn admission. A composite join fires once,
            // after one completed conversion per media part (including repeats).
            let first = payload["model_step"] == 1;
            let joining = self.steps.get("summarize").is_some_and(|p| p == node)
                && payload["model_step"].as_u64()
                    == Some(
                        1 + events
                            .iter()
                            .filter(|previous| {
                                previous.source_ordinal.is_some()
                                    && previous.reason.as_deref() == Some("completed")
                            })
                            .count() as u64,
                    );
            e.edges = self
                .edges
                .iter()
                .filter(|edge| {
                    if edge.to != to {
                        return false;
                    }
                    if edge.input == "scope" {
                        return payload["declared_tools"].as_u64().unwrap_or(0) > 0;
                    }
                    if edge.input == "admit" {
                        return first
                            || joining
                            || (self.steps.get("native").is_some_and(|p| p == node)
                                && !events.iter().any(|e| {
                                    e.phase == "model" && e.path.as_deref() == Some(node)
                                }));
                    }
                    if self.mode == "live" && edge.from == self.entry {
                        return payload["sent_ports"]
                            .as_array()
                            .is_some_and(|ports| ports.iter().any(|v| v == &edge.out));
                    }
                    true
                })
                .map(|edge| edge.id.clone())
                .collect();
            if e.phase == "model" && self.mode == "composite" {
                let merge = self.steps.get("merge").map(|s| endpoint(s));
                let split = self.steps.get("split").map(|s| endpoint(s));
                let used = events
                    .iter()
                    .filter(|e| e.phase == "model" && e.reason.as_deref() == Some("completed"))
                    .filter_map(|e| e.path.as_deref().map(endpoint))
                    .collect::<BTreeSet<_>>();
                e.edges.extend(
                    self.edges
                        .iter()
                        .filter(|edge| {
                            (first && Some(edge.to.as_str()) == split)
                                || (joining
                                    && Some(edge.to.as_str()) == merge
                                    && (used.contains(edge.from.as_str())
                                        || Some(edge.from.as_str()) == split))
                        })
                        .map(|edge| edge.id.clone()),
                );
            }
        }
        events.push(e);
    }
}

#[utoipa::path(get,path="/api/v1/graphs/turns/{session}/{turn}",operation_id="get_graph_replay",tag="graphs",security(("bearer"=[])),
    params(("session"=Uuid,Path),("turn"=Uuid,Path)),
    responses((status=200,body=GraphReplay),(status=403,body=ErrorResponse),(status=404,body=ErrorResponse)))]
pub async fn get_graph_replay(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((session, turn)): Path<(Uuid, Uuid)>,
) -> Result<Json<GraphReplay>> {
    let db = state
        .db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    let params = || [session.into(), turn.into(), auth.id.into()];
    let row=db.query_one(Statement::from_sql_and_values(Postgres,
        "SELECT e.payload->'graph' AS topology,e.payload->'selection' AS selection,e.payload->'conversion_selections' AS conversions,(e.payload->>'deployment_version')::bigint AS version,
         (e.payload->>'model_generation')::uuid AS generation,a.presented_frames,a.submitted_frames,a.model_requests,
         a.dispatched_count,a.succeeded_count,a.history_committed_at
         FROM conversation_events e JOIN chat_sessions s ON s.id=e.session_id
         JOIN users u ON u.id::text=s.creator_id AND u.status='active'
         LEFT JOIN conversation_turn_accounting a ON a.session_id=s.id AND a.turn_id=e.turn_id AND a.owner_id=u.id
         WHERE s.id=$1 AND e.turn_id=$2 AND u.id=$3 AND e.actor='pipeline' AND e.event_type='turn_started'
         AND e.payload->>'owner_id'=s.creator_id AND e.payload->'graph' ? 'digest'",params())).await?.ok_or(AppError::Forbidden)?;
    let missing = || AppError::NotFound("Graph evidence unavailable".into());
    let graph: TraceGraph =
        serde_json::from_value(row.try_get("", "topology")?).map_err(|_| missing())?;
    let selection = row
        .try_get::<Option<Value>>("", "selection")?
        .and_then(|value| serde_json::from_value::<ReplaySelection>(value).ok());
    let conversion_selections = row
        .try_get::<Option<Value>>("", "conversions")?
        .and_then(|value| serde_json::from_value::<Vec<ReplaySelection>>(value).ok())
        .unwrap_or_default();
    let mut events = Vec::new();
    for entry in db.query_all(Statement::from_sql_and_values(Postgres,
        "SELECT event_type,created_at,payload FROM conversation_events WHERE session_id=$1 AND turn_id=$2 ORDER BY sequence LIMIT 512",
        [session.into(),turn.into()])).await?{
        graph.observe(&mut events,entry.try_get("","created_at")?,&entry.try_get::<String>("","event_type")?,&entry.try_get("","payload")?);
    }
    for effect in db.query_all(Statement::from_sql_and_values(Postgres,
        "SELECT e.event_type,e.created_at,f.requires_confirmation FROM execution_effects f JOIN execution_events e USING(effect_id)
         WHERE f.conversation_id=$1 AND f.request_id=$2 AND f.user_id=$3 ORDER BY e.created_at,e.event_id LIMIT 512",params())).await?{
        let phase=match effect.try_get::<String>("","event_type")?.as_str(){
            "proposed" if effect.try_get::<bool>("","requires_confirmation")?=>"pending_approval",
            "proposed"=>"proposed","approved"=>"approved","dispatched"=>"dispatched","succeeded"=>"completed",
            "failed"=>"failed","cancelled"=>"cancelled",_=>"unknown"
        };
        events.push(event(effect.try_get("","created_at")?,phase,graph.steps.get("scope").cloned()));
    }
    for delivery in db.query_all(Statement::from_sql_and_values(Postgres,
        "SELECT d.updated_at,d.status,d.media_kind FROM delivery_responses r JOIN deliveries d USING(response_id)
         WHERE r.conversation_id=$1 AND r.request_id=$2 AND r.user_id=$3 ORDER BY d.updated_at,d.delivery_id LIMIT 512",params())).await?{
        let status=delivery.try_get::<String>("","status")?;
        let phase=match status.as_str(){"completed"=>"delivered","submitted"=>"submitted","cancelled"=>"cancelled","failed"=>"failed",_=>"unknown"};
        let mut e=event(delivery.try_get("","updated_at")?,phase,graph.steps.get("delivery").cloned());
        let medium=delivery.try_get::<String>("","media_kind")?;
        e.edges=graph.edges.iter().filter(|edge|edge.to==graph.result && edge.input==medium).map(|edge|edge.id.clone()).collect();
        events.push(e);
    }
    if let Some(at) = row.try_get("", "history_committed_at")? {
        let mut e = event(at, "committed", graph.steps.get("delivery").cloned());
        if events
            .iter()
            .any(|e| e.phase == "model" && e.reason.as_deref() == Some("completed"))
        {
            e.edges = graph
                .edges
                .iter()
                .filter(|edge| edge.to == graph.result && edge.input == "text")
                .map(|edge| edge.id.clone())
                .collect();
        }
        events.push(e);
    }
    if events.len() == 1 || row.try_get::<Option<i64>>("", "model_requests")?.is_none() {
        events.push(event(
            events.last().ok_or_else(missing)?.at,
            "unknown",
            None,
        ));
    }
    events.sort_by_key(|e| e.at);
    for (i, event) in events.iter_mut().enumerate() {
        event.sequence = i + 1;
    }
    db.commit().await?;
    Ok(Json(GraphReplay {
        version: row.try_get::<i64>("", "version")? as u64,
        generation: row.try_get("", "generation")?,
        graph,
        selection,
        conversion_selections,
        events,
        presented_frames: row.try_get("", "presented_frames")?,
        submitted_frames: row.try_get("", "submitted_frames")?,
        model_requests: row.try_get("", "model_requests")?,
        dispatched: row.try_get("", "dispatched_count")?,
        completed: row.try_get("", "succeeded_count")?,
    }))
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/graphs/turns", get(list_graph_turns))
        .route("/graphs/turns/{session}/{turn}", get(get_graph_replay))
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}
