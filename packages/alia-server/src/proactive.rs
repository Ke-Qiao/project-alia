use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Local, NaiveTime, Utc};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, QuerySelect,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::channels::adapter::{ChannelAdapter, ChannelCapabilities, ChannelTarget};
use crate::channels::pipeline::run_proactive_chat_turn;
use crate::entity::{chat_session, proactive_attempt, proactive_user_state};
use crate::event::EventBus;
use crate::module::ModuleRegistry;
use crate::module::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::{ActionContext, ActionExecutor, ConversationEventEntry};
use crate::settings::SettingsRegistry;
use crate::state::AppState;

pub const DEFAULT_PROACTIVE_CHANNEL_ID: &str = "web";
pub const PROACTIVE_CONVERSATION_TITLE: &str = "Alia 主动陪伴";

const TRIGGER_TIME_CHECK_IN: &str = "time_check_in";
const TRIGGER_MEMORY_FOLLOW_UP: &str = "memory_follow_up";
const TRIGGER_EVENT_NOTICE: &str = "event_notice";

const STATUS_CANDIDATE: &str = "candidate";
const STATUS_SUPPRESSED: &str = "suppressed";
const STATUS_FAILED: &str = "failed";
const STATUS_FEEDBACK: &str = "feedback";

const FEEDBACK_LATER: &str = "later";
const FEEDBACK_LESS_OFTEN: &str = "less_often";
const FEEDBACK_HELPFUL: &str = "helpful";

#[derive(Debug, Clone, Serialize)]
pub struct ProactivePolicySummary {
    pub enabled: bool,
    pub quiet_hours: Vec<String>,
    pub daily_budget: u32,
    pub min_gap_minutes: u32,
    pub cooldown_after_reject_minutes: u32,
    pub allowed_trigger_types: Vec<String>,
    pub sensitive_topics: Vec<String>,
}

impl Default for ProactivePolicySummary {
    fn default() -> Self {
        Self {
            enabled: false,
            quiet_hours: vec!["23:00-08:00".to_string()],
            daily_budget: 4,
            min_gap_minutes: 90,
            cooldown_after_reject_minutes: 180,
            allowed_trigger_types: vec![
                TRIGGER_TIME_CHECK_IN.to_string(),
                TRIGGER_MEMORY_FOLLOW_UP.to_string(),
                TRIGGER_EVENT_NOTICE.to_string(),
            ],
            sensitive_topics: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveStateResponse {
    pub user_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub daily_budget_date: Option<String>,
    pub attempts_today: i32,
    pub unread_count: i32,
    pub cooldown_until: Option<String>,
    pub last_attempt_id: Option<Uuid>,
    pub last_attempt_at: Option<String>,
    pub last_spoken_at: Option<String>,
    pub less_often_level: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveAttemptResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub trigger_type: String,
    pub trigger_source: String,
    pub reason: String,
    pub status: String,
    pub manual_override: bool,
    pub policy_snapshot: serde_json::Value,
    pub suppression_reason: Option<String>,
    pub message_preview: Option<String>,
    pub feedback: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveStatusResponse {
    pub policy: ProactivePolicySummary,
    pub state: ProactiveStateResponse,
    pub conversation_id: Option<Uuid>,
    pub unread_count: i32,
    pub recent_attempts: Vec<ProactiveAttemptResponse>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProactiveCheckRequest {
    pub trigger_type: Option<String>,
    pub reason: Option<String>,
    pub manual_override: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveCheckResponse {
    pub policy: ProactivePolicySummary,
    pub state: ProactiveStateResponse,
    pub attempt: ProactiveAttemptResponse,
    pub conversation_id: Uuid,
    pub generated: bool,
    pub suppressed: bool,
    pub suppression_reason: Option<String>,
    pub assistant: Option<ProactiveAssistantMessage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveAssistantMessage {
    pub role: String,
    pub content: String,
    pub turn_id: Uuid,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProactiveFeedbackRequest {
    pub feedback: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProactiveFeedbackResponse {
    pub policy: ProactivePolicySummary,
    pub state: ProactiveStateResponse,
    pub attempt: ProactiveAttemptResponse,
}

#[derive(Clone)]
pub struct ProactiveService {
    db: DatabaseConnection,
    modules: Arc<ModuleRegistry>,
    event_bus: EventBus,
    settings: SettingsRegistry,
    pipeline_policies: crate::channels::SharedPipelinePolicies,
    debug_output: bool,
}

impl ProactiveService {
    pub fn new(
        db: DatabaseConnection,
        modules: Arc<ModuleRegistry>,
        event_bus: EventBus,
        settings: SettingsRegistry,
        pipeline_policies: crate::channels::SharedPipelinePolicies,
        debug_output: bool,
    ) -> Self {
        Self {
            db,
            modules,
            event_bus,
            settings,
            pipeline_policies,
            debug_output,
        }
    }

    pub async fn status(&self, user_id: Uuid) -> anyhow::Result<ProactiveStatusResponse> {
        let policy = self.load_policy().await;
        let state = self.ensure_state(user_id).await?;
        let state = self.reset_daily_budget_if_needed(state).await?;
        let (state, conversation_id) = self.ensure_conversation(state).await?;
        let recent_attempts = proactive_attempt::Entity::find()
            .filter(proactive_attempt::Column::UserId.eq(user_id))
            .order_by_desc(proactive_attempt::Column::CreatedAt)
            .limit(5)
            .all(&self.db)
            .await?;

        Ok(ProactiveStatusResponse {
            policy,
            unread_count: state.unread_count,
            conversation_id: Some(conversation_id),
            state: state_response(&state),
            recent_attempts: recent_attempts.into_iter().map(attempt_response).collect(),
        })
    }

    pub async fn check(
        &self,
        user_id: Uuid,
        request: ProactiveCheckRequest,
        trigger_source: impl Into<String>,
    ) -> anyhow::Result<ProactiveCheckResponse> {
        let policy = self.load_policy().await;
        let trigger_type = normalize_trigger_type(request.trigger_type.as_deref())?;
        let reason = request
            .reason
            .unwrap_or_else(|| default_reason_for_trigger(&trigger_type).to_string());
        let manual_override = request.manual_override.unwrap_or(false);
        let state = self.ensure_state(user_id).await?;
        let state = self.reset_daily_budget_if_needed(state).await?;
        let (mut state, conversation_id) = self.ensure_conversation(state).await?;

        let mut attempt = self
            .create_attempt(
                user_id,
                conversation_id,
                &trigger_type,
                trigger_source.into(),
                &reason,
                manual_override,
                &policy,
            )
            .await?;
        self.record_event(
            conversation_id,
            attempt.id,
            0,
            "proactive_candidate",
            Some("Proactive candidate evaluated".to_string()),
            serde_json::json!({
                "trigger_type": trigger_type,
                "reason": reason,
                "manual_override": manual_override,
            }),
        )
        .await;

        if let Some(suppression_reason) = evaluate_policy_gate(
            &policy,
            &state,
            &trigger_type,
            &reason,
            manual_override,
            Utc::now(),
        ) {
            attempt = self
                .finish_attempt(
                    attempt,
                    STATUS_SUPPRESSED,
                    None,
                    Some(suppression_reason.clone()),
                    None,
                    None,
                    None,
                )
                .await?;
            state = self
                .update_state_after_attempt(state, Some(attempt.id), None, None, None)
                .await?;
            self.record_event(
                conversation_id,
                attempt.id,
                1,
                "proactive_suppressed",
                Some(suppression_reason.clone()),
                serde_json::json!({
                    "trigger_type": trigger_type,
                    "reason": reason,
                    "suppression_reason": suppression_reason,
                    "manual_override": manual_override,
                }),
            )
            .await;
            return Ok(ProactiveCheckResponse {
                policy,
                state: state_response(&state),
                attempt: attempt_response(attempt),
                conversation_id,
                generated: false,
                suppressed: true,
                suppression_reason: Some(suppression_reason),
                assistant: None,
            });
        }

        let prompt = Self::build_proactive_prompt(&trigger_type, &reason, manual_override);
        let channel = ProactiveTextChannel::new(DEFAULT_PROACTIVE_CHANNEL_ID);
        let target = ChannelTarget {
            user_id: user_id.to_string(),
        };
        let policies = self.pipeline_policies.read().await.clone();
        match run_proactive_chat_turn(
            &prompt,
            &user_id.to_string(),
            conversation_id,
            self.modules.as_ref(),
            &channel,
            &target,
            DEFAULT_PROACTIVE_CHANNEL_ID,
            &self.event_bus,
            self.debug_output,
            &policies,
        )
        .await
        {
            Ok(turn) if !turn.interrupted && !turn.text.trim().is_empty() => {
                let preview = preview(&turn.text, 240);
                let accounting = undelivered_generation_accounting();
                attempt = self
                    .finish_attempt(
                        attempt,
                        accounting.status,
                        Some(turn.turn_id),
                        None,
                        Some(preview),
                        None,
                        None,
                    )
                    .await?;
                state = self
                    .update_state_after_attempt(
                        state,
                        Some(attempt.id),
                        Some(turn.turn_id),
                        accounting.spoken_at,
                        accounting.unread_increment,
                    )
                    .await?;
                Ok(ProactiveCheckResponse {
                    policy,
                    state: state_response(&state),
                    attempt: attempt_response(attempt),
                    conversation_id,
                    generated: true,
                    suppressed: false,
                    suppression_reason: None,
                    assistant: Some(ProactiveAssistantMessage {
                        role: "assistant".to_string(),
                        content: turn.text,
                        turn_id: turn.turn_id,
                    }),
                })
            }
            Ok(turn) => {
                let reason = if turn.interrupted {
                    "interrupted"
                } else {
                    "empty_assistant_message"
                };
                attempt = self
                    .finish_attempt(
                        attempt,
                        STATUS_FAILED,
                        turn.interrupted.then_some(turn.turn_id),
                        None,
                        None,
                        None,
                        Some(reason.to_string()),
                    )
                    .await?;
                state = self
                    .update_state_after_attempt(state, Some(attempt.id), None, None, None)
                    .await?;
                Ok(ProactiveCheckResponse {
                    policy,
                    state: state_response(&state),
                    attempt: attempt_response(attempt),
                    conversation_id,
                    generated: false,
                    suppressed: false,
                    suppression_reason: None,
                    assistant: None,
                })
            }
            Err(error) => {
                let error_message = error.to_string();
                attempt = self
                    .finish_attempt(
                        attempt,
                        STATUS_FAILED,
                        None,
                        None,
                        None,
                        None,
                        Some(error_message),
                    )
                    .await?;
                state = self
                    .update_state_after_attempt(state, Some(attempt.id), None, None, None)
                    .await?;
                Ok(ProactiveCheckResponse {
                    policy,
                    state: state_response(&state),
                    attempt: attempt_response(attempt),
                    conversation_id,
                    generated: false,
                    suppressed: false,
                    suppression_reason: None,
                    assistant: None,
                })
            }
        }
    }

    pub async fn feedback(
        &self,
        user_id: Uuid,
        attempt_id: Uuid,
        request: ProactiveFeedbackRequest,
    ) -> anyhow::Result<ProactiveFeedbackResponse> {
        let feedback = normalize_feedback(&request.feedback)?;
        let policy = self.load_policy().await;
        let attempt = proactive_attempt::Entity::find_by_id(attempt_id)
            .filter(proactive_attempt::Column::UserId.eq(user_id))
            .one(&self.db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("proactive attempt not found"))?;
        let mut active_attempt: proactive_attempt::ActiveModel =
            attempt.clone().into_active_model();
        active_attempt.status = Set(STATUS_FEEDBACK.to_string());
        active_attempt.feedback = Set(Some(feedback.clone()));
        active_attempt.resolved_at = Set(Some(Utc::now().into()));
        let attempt = active_attempt.update(&self.db).await?;

        let state = self.ensure_state(user_id).await?;
        let current_less_often_level = state.less_often_level;
        let mut active_state: proactive_user_state::ActiveModel = state.into_active_model();
        active_state.unread_count = Set(0);
        active_state.updated_at = Set(Utc::now().into());
        match feedback.as_str() {
            FEEDBACK_LATER => {
                active_state.cooldown_until = Set(Some(
                    (Utc::now() + Duration::minutes(policy.cooldown_after_reject_minutes as i64))
                        .into(),
                ));
            }
            FEEDBACK_LESS_OFTEN => {
                active_state.less_often_level = Set((current_less_often_level + 1).clamp(0, 8));
            }
            FEEDBACK_HELPFUL => {}
            _ => {}
        }
        let state = active_state.update(&self.db).await?;

        if let Some(conversation_id) = attempt.conversation_id {
            self.record_event(
                conversation_id,
                attempt.turn_id.unwrap_or(attempt.id),
                9100,
                "proactive_feedback",
                Some(feedback.clone()),
                serde_json::json!({
                    "attempt_id": attempt.id,
                    "feedback": feedback,
                }),
            )
            .await;
        }

        Ok(ProactiveFeedbackResponse {
            policy,
            state: state_response(&state),
            attempt: attempt_response(attempt),
        })
    }

    async fn load_policy(&self) -> ProactivePolicySummary {
        let mut policy = ProactivePolicySummary::default();
        if let Some(value) = self.settings.get("core.policies.proactive.enabled").await
            && let Some(enabled) = value.as_bool()
        {
            policy.enabled = enabled;
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.quiet_hours")
            .await
        {
            policy.quiet_hours = string_array_or(value, policy.quiet_hours);
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.daily_budget")
            .await
        {
            policy.daily_budget = u32_or(value, policy.daily_budget).clamp(1, 24);
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.min_gap_minutes")
            .await
        {
            policy.min_gap_minutes = u32_or(value, policy.min_gap_minutes).clamp(1, 1440);
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.cooldown_after_reject_minutes")
            .await
        {
            policy.cooldown_after_reject_minutes =
                u32_or(value, policy.cooldown_after_reject_minutes).clamp(1, 1440);
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.allowed_trigger_types")
            .await
        {
            policy.allowed_trigger_types = string_array_or(value, policy.allowed_trigger_types);
        }
        if let Some(value) = self
            .settings
            .get("core.policies.proactive.sensitive_topics")
            .await
        {
            policy.sensitive_topics = string_array_or(value, policy.sensitive_topics);
        }
        policy
    }

    async fn ensure_state(&self, user_id: Uuid) -> anyhow::Result<proactive_user_state::Model> {
        if let Some(state) = proactive_user_state::Entity::find_by_id(user_id)
            .one(&self.db)
            .await?
        {
            return Ok(state);
        }
        let now = Utc::now();
        let state = proactive_user_state::ActiveModel {
            user_id: Set(user_id),
            conversation_id: Set(None),
            daily_budget_date: Set(Some(now.date_naive())),
            attempts_today: Set(0),
            unread_count: Set(0),
            cooldown_until: Set(None),
            last_attempt_id: Set(None),
            last_attempt_at: Set(None),
            last_spoken_at: Set(None),
            less_often_level: Set(0),
            created_at: Set(now.into()),
            updated_at: Set(now.into()),
        };
        Ok(state.insert(&self.db).await?)
    }

    async fn reset_daily_budget_if_needed(
        &self,
        state: proactive_user_state::Model,
    ) -> anyhow::Result<proactive_user_state::Model> {
        let today = Utc::now().date_naive();
        if state.daily_budget_date == Some(today) {
            return Ok(state);
        }
        let mut active: proactive_user_state::ActiveModel = state.into_active_model();
        active.daily_budget_date = Set(Some(today));
        active.attempts_today = Set(0);
        active.updated_at = Set(Utc::now().into());
        Ok(active.update(&self.db).await?)
    }

    async fn ensure_conversation(
        &self,
        state: proactive_user_state::Model,
    ) -> anyhow::Result<(proactive_user_state::Model, Uuid)> {
        if let Some(conversation_id) = state.conversation_id
            && chat_session::Entity::find_by_id(conversation_id)
                .one(&self.db)
                .await?
                .is_some()
        {
            return Ok((state, conversation_id));
        }

        let user_id_text = state.user_id.to_string();
        let conversation_id = self
            .modules
            .conversation
            .create_session(DEFAULT_PROACTIVE_CHANNEL_ID, &user_id_text)
            .await?;
        if let Some(session) = chat_session::Entity::find_by_id(conversation_id)
            .one(&self.db)
            .await?
        {
            let mut active: chat_session::ActiveModel = session.into_active_model();
            active.name = Set(Some(PROACTIVE_CONVERSATION_TITLE.to_string()));
            active.updated_at = Set(Utc::now().into());
            active.update(&self.db).await?;
        }
        let mut active: proactive_user_state::ActiveModel = state.into_active_model();
        active.conversation_id = Set(Some(conversation_id));
        active.updated_at = Set(Utc::now().into());
        let state = active.update(&self.db).await?;
        Ok((state, conversation_id))
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_attempt(
        &self,
        user_id: Uuid,
        conversation_id: Uuid,
        trigger_type: &str,
        trigger_source: String,
        reason: &str,
        manual_override: bool,
        policy: &ProactivePolicySummary,
    ) -> anyhow::Result<proactive_attempt::Model> {
        let now = Utc::now();
        let active = proactive_attempt::ActiveModel {
            id: Set(Uuid::new_v4()),
            user_id: Set(user_id),
            conversation_id: Set(Some(conversation_id)),
            turn_id: Set(None),
            trigger_type: Set(trigger_type.to_string()),
            trigger_source: Set(trigger_source),
            reason: Set(reason.to_string()),
            status: Set(STATUS_CANDIDATE.to_string()),
            manual_override: Set(manual_override),
            policy_snapshot: Set(serde_json::to_value(policy)?),
            suppression_reason: Set(None),
            message_preview: Set(None),
            feedback: Set(None),
            error: Set(None),
            created_at: Set(now.into()),
            resolved_at: Set(None),
        };
        Ok(active.insert(&self.db).await?)
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_attempt(
        &self,
        attempt: proactive_attempt::Model,
        status: &str,
        turn_id: Option<Uuid>,
        suppression_reason: Option<String>,
        message_preview: Option<String>,
        feedback: Option<String>,
        error: Option<String>,
    ) -> anyhow::Result<proactive_attempt::Model> {
        let mut active: proactive_attempt::ActiveModel = attempt.into_active_model();
        active.status = Set(status.to_string());
        if turn_id.is_some() {
            active.turn_id = Set(turn_id);
        }
        if suppression_reason.is_some() {
            active.suppression_reason = Set(suppression_reason);
        }
        if message_preview.is_some() {
            active.message_preview = Set(message_preview);
        }
        if feedback.is_some() {
            active.feedback = Set(feedback);
        }
        if error.is_some() {
            active.error = Set(error);
        }
        active.resolved_at = Set(Some(Utc::now().into()));
        Ok(active.update(&self.db).await?)
    }

    async fn update_state_after_attempt(
        &self,
        state: proactive_user_state::Model,
        attempt_id: Option<Uuid>,
        _turn_id: Option<Uuid>,
        spoken_at: Option<DateTime<Utc>>,
        unread_increment: Option<i32>,
    ) -> anyhow::Result<proactive_user_state::Model> {
        let current_attempts = state.attempts_today;
        let current_unread = state.unread_count;
        let mut active: proactive_user_state::ActiveModel = state.into_active_model();
        active.last_attempt_at = Set(Some(Utc::now().into()));
        active.updated_at = Set(Utc::now().into());
        if let Some(attempt_id) = attempt_id {
            active.last_attempt_id = Set(Some(attempt_id));
        }
        if let Some(spoken_at) = spoken_at {
            active.last_spoken_at = Set(Some(spoken_at.into()));
            active.attempts_today = Set(current_attempts.saturating_add(1));
        }
        if let Some(delta) = unread_increment {
            active.unread_count = Set(current_unread.saturating_add(delta).max(0));
        }
        Ok(active.update(&self.db).await?)
    }

    fn build_proactive_prompt(trigger_type: &str, reason: &str, manual_override: bool) -> String {
        format!(
            "You are Alia, a personal desktop companion. Generate one short proactive assistant message.\n\
             Requirements:\n\
             - Write only the assistant message, no labels and no hidden prompt.\n\
             - Keep it concise: 1-3 sentences.\n\
             - Be warm and useful, but do not claim the user asked you.\n\
             - Do not mention policy, trigger internals, manual override, or scheduling.\n\
             - If the trigger is weak, prefer a gentle check-in instead of inventing facts.\n\n\
             Trigger type: {trigger_type}\n\
             Trigger reason: {reason}\n\
             Manual check: {manual_override}\n\
             For memory follow-up, use only the typed trigger reason above. No raw memory snippets are available yet."
        )
    }

    async fn record_event(
        &self,
        conversation_id: Uuid,
        turn_id: Uuid,
        sequence: i32,
        event_type: &str,
        summary: Option<String>,
        payload: serde_json::Value,
    ) {
        let event = ConversationEventEntry {
            turn_id,
            sequence,
            event_type: event_type.to_string(),
            actor: "proactive".to_string(),
            summary,
            payload,
        };
        if let Err(error) = self
            .modules
            .conversation
            .append_event(conversation_id, event)
            .await
        {
            tracing::debug!(error = ?error, "failed to append proactive conversation event");
        }
    }
}

pub fn evaluate_policy_gate(
    policy: &ProactivePolicySummary,
    state: &proactive_user_state::Model,
    trigger_type: &str,
    reason: &str,
    manual_override: bool,
    now: DateTime<Utc>,
) -> Option<String> {
    if !policy
        .allowed_trigger_types
        .iter()
        .any(|value| value == trigger_type)
    {
        return Some("trigger_not_allowed".to_string());
    }
    if contains_sensitive_topic(reason, &policy.sensitive_topics) {
        return Some("sensitive_topic".to_string());
    }
    if manual_override {
        return None;
    }
    if !policy.enabled {
        return Some("disabled".to_string());
    }
    if is_in_quiet_hours(now.with_timezone(&Local).time(), &policy.quiet_hours) {
        return Some("quiet_hours".to_string());
    }
    let budget = effective_daily_budget(policy.daily_budget, state.less_often_level);
    if state.attempts_today >= budget as i32 {
        return Some("daily_budget_exhausted".to_string());
    }
    let effective_gap = effective_min_gap_minutes(policy.min_gap_minutes, state.less_often_level);
    if let Some(last_spoken_at) = state.last_spoken_at {
        let last_spoken_at: DateTime<Utc> = last_spoken_at.into();
        if now.signed_duration_since(last_spoken_at) < Duration::minutes(effective_gap as i64) {
            return Some("min_gap".to_string());
        }
    }
    if let Some(cooldown_until) = state.cooldown_until {
        let cooldown_until: DateTime<Utc> = cooldown_until.into();
        if now < cooldown_until {
            return Some("cooldown".to_string());
        }
    }
    None
}

fn effective_daily_budget(daily_budget: u32, less_often_level: i32) -> u32 {
    daily_budget
        .saturating_sub(less_often_level.max(0) as u32)
        .max(1)
}

fn effective_min_gap_minutes(min_gap_minutes: u32, less_often_level: i32) -> u32 {
    min_gap_minutes.saturating_mul((less_often_level.max(0) as u32).saturating_add(1))
}

fn is_in_quiet_hours(now: NaiveTime, quiet_hours: &[String]) -> bool {
    quiet_hours
        .iter()
        .filter_map(|range| parse_quiet_range(range))
        .any(|(start, end)| {
            if start <= end {
                now >= start && now < end
            } else {
                now >= start || now < end
            }
        })
}

fn parse_quiet_range(value: &str) -> Option<(NaiveTime, NaiveTime)> {
    let (start, end) = value.split_once('-')?;
    let start = parse_time(start.trim())?;
    let end = parse_time(end.trim())?;
    Some((start, end))
}

fn parse_time(value: &str) -> Option<NaiveTime> {
    let (hour, minute) = value.split_once(':')?;
    let hour = hour.parse::<u32>().ok()?;
    let minute = minute.parse::<u32>().ok()?;
    NaiveTime::from_hms_opt(hour, minute, 0)
}

fn contains_sensitive_topic(reason: &str, sensitive_topics: &[String]) -> bool {
    let reason = reason.to_lowercase();
    sensitive_topics
        .iter()
        .map(|topic| topic.trim().to_lowercase())
        .filter(|topic| !topic.is_empty())
        .any(|topic| reason.contains(&topic))
}

fn normalize_trigger_type(value: Option<&str>) -> anyhow::Result<String> {
    let value = value.unwrap_or(TRIGGER_TIME_CHECK_IN).trim();
    match value {
        TRIGGER_TIME_CHECK_IN | TRIGGER_MEMORY_FOLLOW_UP | TRIGGER_EVENT_NOTICE => {
            Ok(value.to_string())
        }
        other => anyhow::bail!("unsupported proactive trigger_type: {other}"),
    }
}

fn default_reason_for_trigger(trigger_type: &str) -> &'static str {
    match trigger_type {
        TRIGGER_MEMORY_FOLLOW_UP => "Memory follow-up check",
        TRIGGER_EVENT_NOTICE => "Event notice",
        _ => "Time-based companion check-in",
    }
}

fn normalize_feedback(value: &str) -> anyhow::Result<String> {
    match value.trim() {
        FEEDBACK_LATER => Ok(FEEDBACK_LATER.to_string()),
        FEEDBACK_LESS_OFTEN => Ok(FEEDBACK_LESS_OFTEN.to_string()),
        FEEDBACK_HELPFUL => Ok(FEEDBACK_HELPFUL.to_string()),
        other => anyhow::bail!("unsupported proactive feedback: {other}"),
    }
}

fn string_array_or(value: serde_json::Value, fallback: Vec<String>) -> Vec<String> {
    match value {
        serde_json::Value::Array(values) => {
            let result = values
                .into_iter()
                .filter_map(|value| value.as_str().map(str::trim).map(ToOwned::to_owned))
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            if result.is_empty() { fallback } else { result }
        }
        serde_json::Value::String(value) => {
            let result = value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>();
            if result.is_empty() { fallback } else { result }
        }
        _ => fallback,
    }
}

fn u32_or(value: serde_json::Value, fallback: u32) -> u32 {
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(fallback)
}

fn state_response(state: &proactive_user_state::Model) -> ProactiveStateResponse {
    ProactiveStateResponse {
        user_id: state.user_id,
        conversation_id: state.conversation_id,
        daily_budget_date: state.daily_budget_date.map(|date| date.to_string()),
        attempts_today: state.attempts_today,
        unread_count: state.unread_count,
        cooldown_until: state.cooldown_until.map(|value| value.to_rfc3339()),
        last_attempt_id: state.last_attempt_id,
        last_attempt_at: state.last_attempt_at.map(|value| value.to_rfc3339()),
        last_spoken_at: state.last_spoken_at.map(|value| value.to_rfc3339()),
        less_often_level: state.less_often_level,
    }
}

fn attempt_response(attempt: proactive_attempt::Model) -> ProactiveAttemptResponse {
    ProactiveAttemptResponse {
        id: attempt.id,
        user_id: attempt.user_id,
        conversation_id: attempt.conversation_id,
        turn_id: attempt.turn_id,
        trigger_type: attempt.trigger_type,
        trigger_source: attempt.trigger_source,
        reason: attempt.reason,
        status: attempt.status,
        manual_override: attempt.manual_override,
        policy_snapshot: attempt.policy_snapshot,
        suppression_reason: attempt.suppression_reason,
        message_preview: attempt.message_preview,
        feedback: attempt.feedback,
        error: attempt.error,
        created_at: attempt.created_at.to_rfc3339(),
        resolved_at: attempt.resolved_at.map(|value| value.to_rfc3339()),
    }
}

fn preview(value: &str, max_chars: usize) -> String {
    let mut result = value.chars().take(max_chars).collect::<String>();
    if value.chars().count() > max_chars {
        result.push('…');
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AttemptAccounting {
    status: &'static str,
    spoken_at: Option<DateTime<Utc>>,
    unread_increment: Option<i32>,
}

fn undelivered_generation_accounting() -> AttemptAccounting {
    // Phase 0 preserves the existing public status vocabulary. `generated=true`
    // and `message_preview` expose the draft without claiming delivery.
    AttemptAccounting {
        status: STATUS_CANDIDATE,
        spoken_at: None,
        unread_increment: None,
    }
}

pub struct ProactiveCheckActionExecutor {
    service: Arc<ProactiveService>,
}

impl ProactiveCheckActionExecutor {
    pub fn new(service: Arc<ProactiveService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl ActionExecutor for ProactiveCheckActionExecutor {
    fn action_type(&self) -> &str {
        "proactive_check"
    }

    async fn execute(
        &self,
        config: &serde_json::Value,
        ctx: &ActionContext,
    ) -> anyhow::Result<serde_json::Value> {
        let request = ProactiveCheckRequest {
            trigger_type: config
                .get("trigger_type")
                .and_then(|value| value.as_str())
                .map(ToOwned::to_owned),
            reason: config
                .get("reason")
                .and_then(|value| value.as_str())
                .map(ToOwned::to_owned),
            manual_override: config
                .get("manual_override")
                .and_then(|value| value.as_bool()),
        };
        let response = self
            .service
            .check(ctx.user_id, request, ctx.source.clone())
            .await?;
        Ok(serde_json::to_value(response)?)
    }
}

struct ProactiveTextChannel {
    id: String,
}

impl ProactiveTextChannel {
    fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

#[async_trait]
impl ModuleLifecycle for ProactiveTextChannel {
    fn name(&self) -> &'static str {
        "proactive_text_channel"
    }

    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Healthy
    }
}

#[async_trait]
impl ChannelAdapter for ProactiveTextChannel {
    fn channel_type(&self) -> &'static str {
        "proactive"
    }

    fn channel_id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            text: true,
            streaming: false,
            ..ChannelCapabilities::default()
        }
    }

    async fn send_message(&self, _target: &ChannelTarget, _msg: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

pub fn proactive_service_from_state(state: &AppState) -> Arc<ProactiveService> {
    state.proactive.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proactive_state(attempts_today: i32) -> proactive_user_state::Model {
        let now = Utc::now();
        proactive_user_state::Model {
            user_id: Uuid::new_v4(),
            conversation_id: None,
            daily_budget_date: Some(now.date_naive()),
            attempts_today,
            unread_count: 0,
            cooldown_until: None,
            last_attempt_id: None,
            last_attempt_at: None,
            last_spoken_at: None,
            less_often_level: 0,
            created_at: now.into(),
            updated_at: now.into(),
        }
    }

    #[test]
    fn trigger_normalization_defaults_but_rejects_unknown_values() {
        assert_eq!(normalize_trigger_type(None).unwrap(), TRIGGER_TIME_CHECK_IN);
        assert_eq!(
            normalize_trigger_type(Some(TRIGGER_MEMORY_FOLLOW_UP)).unwrap(),
            TRIGGER_MEMORY_FOLLOW_UP
        );
        assert!(normalize_trigger_type(Some("unknown")).is_err());
        assert!(normalize_trigger_type(Some("")).is_err());
    }

    #[test]
    fn memory_follow_up_prompt_uses_typed_reason_without_raw_snippet_section() {
        let reason = "Ask whether the user's presentation went well";
        let prompt =
            ProactiveService::build_proactive_prompt(TRIGGER_MEMORY_FOLLOW_UP, reason, false);

        assert!(prompt.contains(reason));
        assert!(!prompt.contains("Relevant memories:"));
    }

    #[test]
    fn undelivered_generation_does_not_claim_delivery_or_consume_spoken_budget() {
        let accounting = undelivered_generation_accounting();

        assert_eq!(accounting.status, STATUS_CANDIDATE);
        assert_eq!(accounting.spoken_at, None);
        assert_eq!(accounting.unread_increment, None);
    }

    #[test]
    fn manual_override_keeps_safety_and_trigger_gates() {
        let policy = ProactivePolicySummary {
            sensitive_topics: vec!["secret".to_string()],
            ..ProactivePolicySummary::default()
        };
        let state = proactive_state(0);
        assert_eq!(
            evaluate_policy_gate(&policy, &state, "unknown", "hello", true, Utc::now()),
            Some("trigger_not_allowed".to_string())
        );
        assert_eq!(
            evaluate_policy_gate(
                &policy,
                &state,
                TRIGGER_TIME_CHECK_IN,
                "secret topic",
                true,
                Utc::now()
            ),
            Some("sensitive_topic".to_string())
        );
    }

    #[test]
    fn manual_override_bypasses_disabled_budget_gap_and_cooldown() {
        let policy = ProactivePolicySummary {
            enabled: false,
            daily_budget: 1,
            min_gap_minutes: 90,
            ..ProactivePolicySummary::default()
        };
        let mut state = proactive_state(3);
        let now = Utc::now();
        state.last_spoken_at = Some(now.into());
        state.cooldown_until = Some((now + Duration::hours(1)).into());
        assert_eq!(
            evaluate_policy_gate(
                &policy,
                &state,
                TRIGGER_TIME_CHECK_IN,
                "manual check",
                true,
                now
            ),
            None
        );
    }

    #[test]
    fn automatic_gate_blocks_disabled_budget_gap_and_cooldown() {
        let state = proactive_state(0);
        let disabled = ProactivePolicySummary::default();
        assert_eq!(
            evaluate_policy_gate(
                &disabled,
                &state,
                TRIGGER_TIME_CHECK_IN,
                "check",
                false,
                Utc::now()
            ),
            Some("disabled".to_string())
        );

        let enabled = ProactivePolicySummary {
            enabled: true,
            daily_budget: 1,
            quiet_hours: Vec::new(),
            ..ProactivePolicySummary::default()
        };
        assert_eq!(
            evaluate_policy_gate(
                &enabled,
                &proactive_state(1),
                TRIGGER_TIME_CHECK_IN,
                "check",
                false,
                Utc::now()
            ),
            Some("daily_budget_exhausted".to_string())
        );

        let now = Utc::now();
        let mut recent = proactive_state(0);
        recent.last_spoken_at = Some(now.into());
        assert_eq!(
            evaluate_policy_gate(
                &enabled,
                &recent,
                TRIGGER_TIME_CHECK_IN,
                "check",
                false,
                now
            ),
            Some("min_gap".to_string())
        );

        let mut cooldown = proactive_state(0);
        cooldown.cooldown_until = Some((now + Duration::minutes(30)).into());
        assert_eq!(
            evaluate_policy_gate(
                &enabled,
                &cooldown,
                TRIGGER_TIME_CHECK_IN,
                "check",
                false,
                now
            ),
            Some("cooldown".to_string())
        );
    }

    #[test]
    fn quiet_hour_parser_handles_midnight_wrap() {
        let ranges = vec!["23:00-08:00".to_string()];
        assert!(is_in_quiet_hours(
            NaiveTime::from_hms_opt(23, 30, 0).unwrap(),
            &ranges
        ));
        assert!(is_in_quiet_hours(
            NaiveTime::from_hms_opt(7, 59, 0).unwrap(),
            &ranges
        ));
        assert!(!is_in_quiet_hours(
            NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
            &ranges
        ));
    }
}
