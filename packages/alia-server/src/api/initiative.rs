use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::affective_shadow::{
    CursorPage, InitiativeDecisionView, InitiativeFeedbackView, ShadowFeedbackInput,
};
use crate::api::cognition::{
    CognitionCursorQuery, CognitionObservationDeliveryResponse, CognitionOpeningGenerationResponse,
    CognitionVoiceDeliveryResponse, map_shadow_internal_error, map_shadow_query_error,
};
use crate::auth::AuthUser;
use crate::error::{AppError, Result};
use crate::state::AppState;

const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;
const MAX_TARGET_ID_CHARS: usize = 512;

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InitiativeDecisionSummaryResponse {
    pub id: String,
    pub source_event_sequence: i64,
    pub action: String,
    pub outcome: String,
    pub reason_code: String,
    pub utility: f32,
    pub evaluated_at: DateTime<Utc>,
    pub runtime_mode: String,
    pub delivery_attempted: bool,
    pub delivery_status: String,
    pub generation: Option<CognitionOpeningGenerationResponse>,
    pub delivery: Option<CognitionObservationDeliveryResponse>,
    pub voice_delivery: Option<CognitionVoiceDeliveryResponse>,
}

impl From<&InitiativeDecisionView> for InitiativeDecisionSummaryResponse {
    fn from(value: &InitiativeDecisionView) -> Self {
        Self {
            id: value.decision_id.clone(),
            source_event_sequence: value.source_event_seq,
            action: value.chosen_action.clone(),
            outcome: value.outcome.clone(),
            reason_code: value.reason_code.clone(),
            utility: value.utility,
            evaluated_at: value.evaluated_at,
            runtime_mode: value.runtime_mode.to_string(),
            delivery_attempted: value.delivery_attempted,
            delivery_status: value.delivery_status.clone(),
            generation: value.generation.clone().map(Into::into),
            delivery: value.delivery.clone().map(Into::into),
            voice_delivery: value.voice_delivery.clone().map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InitiativeDecisionPage {
    pub items: Vec<InitiativeDecisionSummaryResponse>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

impl From<CursorPage<InitiativeDecisionView>> for InitiativeDecisionPage {
    fn from(value: CursorPage<InitiativeDecisionView>) -> Self {
        Self {
            items: value.items.iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
            has_more: value.has_more,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InitiativeDecisionDetailResponse {
    pub id: String,
    pub source_event_sequence: i64,
    pub action: String,
    pub outcome: String,
    pub reason_code: String,
    pub utility: f32,
    pub evaluated_at: DateTime<Utc>,
    pub runtime_mode: String,
    pub delivery_attempted: bool,
    pub delivery_status: String,
    pub generation: Option<CognitionOpeningGenerationResponse>,
    pub delivery: Option<CognitionObservationDeliveryResponse>,
    pub voice_delivery: Option<CognitionVoiceDeliveryResponse>,
    #[schema(value_type = Object)]
    pub decision: Value,
    #[schema(value_type = Vec<Object>)]
    pub candidates: Value,
    #[schema(value_type = Option<Object>)]
    pub estimate: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub thought: Option<Value>,
    #[schema(value_type = Object)]
    pub context: Value,
    #[schema(value_type = Option<Object>)]
    pub would_expression: Option<Value>,
    pub config_version: String,
    pub evaluator_version: String,
    pub model_version: Option<String>,
    pub prompt_version: Option<String>,
}

impl From<InitiativeDecisionView> for InitiativeDecisionDetailResponse {
    fn from(value: InitiativeDecisionView) -> Self {
        let summary = InitiativeDecisionSummaryResponse::from(&value);
        let would_expression = value
            .decision
            .get("would_expression")
            .filter(|value| !value.is_null())
            .cloned();
        Self {
            id: summary.id,
            source_event_sequence: summary.source_event_sequence,
            action: summary.action,
            outcome: summary.outcome,
            reason_code: summary.reason_code,
            utility: summary.utility,
            evaluated_at: summary.evaluated_at,
            runtime_mode: summary.runtime_mode,
            delivery_attempted: summary.delivery_attempted,
            delivery_status: summary.delivery_status,
            generation: summary.generation,
            delivery: summary.delivery,
            voice_delivery: summary.voice_delivery,
            decision: value.decision,
            candidates: value.candidates,
            estimate: value.estimate,
            thought: value.thought,
            context: value.context,
            would_expression,
            config_version: value.config_version,
            evaluator_version: value.evaluator_version,
            model_version: value.model_version,
            prompt_version: value.prompt_version,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InitiativeFeedbackKind {
    WrongInference,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InitiativeFeedbackTargetRequest {
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InitiativeFeedbackRequest {
    pub kind: InitiativeFeedbackKind,
    pub idempotency_key: String,
    pub target: InitiativeFeedbackTargetRequest,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InitiativeFeedbackResponse {
    pub id: String,
    pub kind: String,
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
    pub decision_id: Option<String>,
    #[schema(value_type = Vec<Object>)]
    pub affected_sources: Value,
    pub reliability_delta: f32,
    pub reliability_expires_at: DateTime<Utc>,
    pub trust_delta: f32,
    pub recorded_at: DateTime<Utc>,
    pub reliability_scope: String,
}

impl From<InitiativeFeedbackView> for InitiativeFeedbackResponse {
    fn from(value: InitiativeFeedbackView) -> Self {
        Self {
            id: value.id,
            kind: value.kind,
            estimate_id: value.estimate_id,
            episode_id: value.episode_id,
            estimate_fingerprint: value.estimate_fingerprint,
            decision_id: value.decision_id,
            affected_sources: value.affected_sources,
            reliability_delta: value.reliability_delta,
            reliability_expires_at: value.reliability_expires_at,
            trust_delta: value.trust_delta,
            recorded_at: value.recorded_at,
            reliability_scope: value.reliability_scope.to_string(),
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/initiative/decisions",
    tag = "initiative",
    security(("bearer" = [])),
    params(
        ("cursor" = Option<String>, Query, description = "Opaque continuation cursor from the previous page"),
        ("limit" = Option<u64>, Query, description = "Page size; defaults to 50 and is capped at 200")
    ),
    responses(
        (status = 200, description = "Initiative decision summaries with optional durable Web delivery receipts", body = InitiativeDecisionPage),
        (status = 400, description = "Invalid cursor"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 500, description = "Initiative decisions could not be read")
    )
)]
pub async fn list_decisions(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<CognitionCursorQuery>,
) -> Result<Json<InitiativeDecisionPage>> {
    let page = state
        .affective_shadow
        .decisions(auth.id, query.cursor.as_deref(), query.limit)
        .await
        .map_err(map_shadow_query_error)?;
    Ok(Json(page.into()))
}

#[utoipa::path(
    get,
    path = "/api/v1/initiative/decisions/{id}",
    tag = "initiative",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Exact decision identifier")),
    responses(
        (status = 200, description = "Full shadow decision trace", body = InitiativeDecisionDetailResponse),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 404, description = "Decision does not exist for the authenticated user"),
        (status = 500, description = "Initiative decision could not be read")
    )
)]
pub async fn get_decision(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<InitiativeDecisionDetailResponse>> {
    let id = required_target_text("decision id", id)?;
    let decision = state
        .affective_shadow
        .decision(auth.id, &id)
        .await
        .map_err(map_shadow_internal_error)?
        .ok_or_else(|| AppError::NotFound("initiative decision not found".to_string()))?;
    Ok(Json(decision.into()))
}

#[utoipa::path(
    post,
    path = "/api/v1/initiative/feedback",
    tag = "initiative",
    security(("bearer" = [])),
    request_body = InitiativeFeedbackRequest,
    responses(
        (status = 200, description = "Idempotent exact-target wrong-inference feedback", body = InitiativeFeedbackResponse),
        (status = 400, description = "Invalid target or conflicting idempotency-key reuse"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Feedback could not be recorded")
    )
)]
pub async fn submit_feedback(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<InitiativeFeedbackRequest>,
) -> Result<Json<InitiativeFeedbackResponse>> {
    let input = feedback_input(auth.id, body, Utc::now())?;
    let response = state
        .affective_shadow
        .record_feedback(input)
        .await
        .map_err(map_feedback_error)?;
    Ok(Json(response.into()))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/initiative/decisions", get(list_decisions))
        .route("/initiative/decisions/{id}", get(get_decision))
        .route("/initiative/feedback", post(submit_feedback))
}

fn feedback_input(
    user_id: uuid::Uuid,
    body: InitiativeFeedbackRequest,
    recorded_at: DateTime<Utc>,
) -> Result<ShadowFeedbackInput> {
    let idempotency_key = body.idempotency_key.trim();
    if idempotency_key.is_empty() {
        return Err(AppError::Validation(
            "idempotency_key cannot be empty".to_string(),
        ));
    }
    if idempotency_key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS {
        return Err(AppError::Validation(format!(
            "idempotency_key must be at most {MAX_IDEMPOTENCY_KEY_CHARS} characters"
        )));
    }
    let estimate_id = required_target_text("target.estimate_id", body.target.estimate_id)?;
    let episode_id = required_target_text("target.episode_id", body.target.episode_id)?;
    if estimate_id.chars().count() > MAX_TARGET_ID_CHARS
        || episode_id.chars().count() > MAX_TARGET_ID_CHARS
    {
        return Err(AppError::Validation(format!(
            "target identifiers must be at most {MAX_TARGET_ID_CHARS} characters"
        )));
    }
    let estimate_fingerprint = body.target.estimate_fingerprint.trim();
    if estimate_fingerprint.len() != 64
        || !estimate_fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(AppError::Validation(
            "target.estimate_fingerprint must be a lowercase 64-character hexadecimal SHA-256"
                .to_string(),
        ));
    }
    Ok(ShadowFeedbackInput {
        user_id,
        idempotency_key: idempotency_key.to_string(),
        estimate_id,
        episode_id,
        estimate_fingerprint: estimate_fingerprint.to_string(),
        recorded_at,
    })
}

fn required_target_text(path: &str, value: String) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation(format!("{path} cannot be empty")));
    }
    Ok(value.to_string())
}

fn map_feedback_error(error: anyhow::Error) -> AppError {
    let message = error.to_string();
    if message == "wrong inference feedback target was rejected"
        || message == "cognitive event idempotency key was reused with different content"
    {
        AppError::Validation(message)
    } else {
        map_shadow_internal_error(error)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 22, 9, 30, 0)
            .single()
            .expect("valid test timestamp")
    }

    #[test]
    fn feedback_request_has_no_user_id_and_authentication_supplies_it() {
        let user_id = Uuid::new_v4();
        let body = InitiativeFeedbackRequest {
            kind: InitiativeFeedbackKind::WrongInference,
            idempotency_key: " feedback-retry-1 ".to_string(),
            target: InitiativeFeedbackTargetRequest {
                estimate_id: "estimate-1".to_string(),
                episode_id: "episode-1".to_string(),
                estimate_fingerprint: "a".repeat(64),
            },
        };
        let serialized = serde_json::to_value(&body).expect("request serializes");
        assert!(serialized.get("user_id").is_none());

        let mut forged = serialized.clone();
        forged["user_id"] = json!(Uuid::new_v4());
        assert!(serde_json::from_value::<InitiativeFeedbackRequest>(forged).is_err());

        let input = feedback_input(user_id, body, at()).expect("feedback normalizes");
        assert_eq!(input.user_id, user_id);
        assert_eq!(input.idempotency_key, "feedback-retry-1");
        assert_eq!(input.estimate_fingerprint, "a".repeat(64));
    }

    #[test]
    fn feedback_requires_a_lowercase_fingerprint() {
        let body = InitiativeFeedbackRequest {
            kind: InitiativeFeedbackKind::WrongInference,
            idempotency_key: "feedback-1".to_string(),
            target: InitiativeFeedbackTargetRequest {
                estimate_id: "estimate-1".to_string(),
                episode_id: "episode-1".to_string(),
                estimate_fingerprint: "A".repeat(64),
            },
        };

        assert!(matches!(
            feedback_input(Uuid::new_v4(), body, at()),
            Err(AppError::Validation(message)) if message.contains("lowercase")
        ));
    }

    #[test]
    fn decision_detail_exposes_would_expression_without_changing_shadow_boundary() {
        let decision = InitiativeDecisionView {
            source_event_seq: 1,
            generation_id: None,
            decision_id: "decision-1".to_string(),
            candidate_set_id: "candidate-set-1".to_string(),
            estimate_id: Some("estimate-1".to_string()),
            estimate_fingerprint: Some("a".repeat(64)),
            episode_id: Some("episode-1".to_string()),
            thought_id: Some("thought-1".to_string()),
            chosen_action: "comfort_statement".to_string(),
            outcome: "selected".to_string(),
            reason: "affective_support_statement".to_string(),
            reason_code: "selected:affective_support_statement".to_string(),
            confidence: 0.8,
            utility: 0.72,
            low_intensity: false,
            score: json!({ "utility": 0.72 }),
            estimate: Some(json!({ "id": "estimate-1" })),
            affect: json!({}),
            thought: Some(json!({ "id": "thought-1" })),
            context: json!({}),
            candidates: json!([]),
            decision: json!({
                "score": { "utility": 0.72 },
                "would_expression": { "utterance": "我在。" }
            }),
            runtime_mode: "shadow",
            delivery_attempted: false,
            delivery_status: "shadow_not_delivered".to_string(),
            generation: None,
            delivery: None,
            voice_delivery: None,
            config_version: "cognition-v1".to_string(),
            evaluator_version: "affective-shadow-v1".to_string(),
            model_version: None,
            prompt_version: None,
            evaluated_at: at(),
        };
        let shadow_summary = InitiativeDecisionSummaryResponse::from(&decision);
        assert_eq!(shadow_summary.source_event_sequence, 1);
        assert_eq!(shadow_summary.runtime_mode, "shadow");
        let mut active_decision = decision.clone();
        active_decision.source_event_seq = 2;
        active_decision.runtime_mode = "active_observation_driven";
        let active_summary = InitiativeDecisionSummaryResponse::from(&active_decision);
        assert_eq!(active_summary.source_event_sequence, 2);
        assert_eq!(active_summary.runtime_mode, "active_observation_driven");

        let detail = InitiativeDecisionDetailResponse::from(decision);
        assert_eq!(
            detail.would_expression,
            Some(json!({ "utterance": "我在。" }))
        );
        assert_eq!(detail.decision["score"]["utility"], 0.72);
        assert_eq!(detail.source_event_sequence, 1);
        assert!(!detail.delivery_attempted);
        assert_eq!(detail.delivery_status, "shadow_not_delivered");
    }
}
