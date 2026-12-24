use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration as StdDuration;

use crate::config::{
    AffectPolicySection, DialoguePolicyResourceSection, ExpressionPolicySection,
    ExpressionStyleSection, RegulationPolicySection, ServerConfig,
};
use crate::providers::adapter::TtsCapabilities;
use chrono::{DateTime, Duration, Utc};
use sea_orm::DatabaseConnection;

use super::abi::ExternalExpressionPlugin;
use super::affect::{
    AffectAssistantResponse, AffectDeltas, AppraisalEvent, AppraisalScope, AppraisalSource,
    AppraisalTarget,
};
use super::appraisal::{
    AppraisalContext, AppraisalEnginePlugin, RuleBasedAppraisalEngine,
    TextClassifierAppraisalEngine,
};
use super::extension::{
    ExpressionExtensionRegistry, ExpressionPlannerPlugin, ExpressionPlanningContext,
    ExpressionSafetyPolicyPlugin, safety_modification, validate_expression_plan,
};
use super::regulation::regulate_expression;
use super::types::{
    AffectSnapshot, ExpressionCapabilitySnapshot, ExpressionInput, ExpressionIntent,
    ExpressionPlan, ExpressionPriority, ExpressionSafetyClass, ExpressionTimelineAction,
    ExpressiveStance, FallbackPolicy, ProsodyControls, SpeechExpression,
};

#[derive(Debug)]
pub struct ExpressionRuntime {
    policy: ExpressionPolicySection,
    regulation: RegulationPolicySection,
    preview_affect: AffectPolicySection,
    writer: super::provenance::AppraisalWriter,
    styles: BTreeMap<String, ExpressionStyleSection>,
    dialogue_policy: DialoguePolicyResourceSection,
    extensions: ExpressionExtensionRegistry,
    safety_state: ExpressionSafetyRuntimeState,
    orchestrator: crate::expression::orchestrator::ExpressionOrchestrator,
}

#[derive(Debug, Default)]
struct ExpressionSafetyRuntimeState {
    action_history: RwLock<BTreeMap<String, Vec<DateTime<Utc>>>>,
}

impl ExpressionRuntime {
    pub fn from_config(config: &ServerConfig) -> Self {
        let runtime = Self {
            policy: config.policies.expression.clone(),
            regulation: config.policies.regulation.clone(),
            preview_affect: config.policies.affect.clone(),
            writer: super::provenance::AppraisalWriter::default(),
            styles: config.profiles.expression_styles.clone(),
            dialogue_policy: config.resources.dialogue_policy.clone(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };
        if let Err(error) = runtime.register_appraisal_engine(Arc::new(
            TextClassifierAppraisalEngine::new(config.resources.appraisal_lexicons.clone()),
        )) {
            tracing::warn!(
                error = ?error,
                "failed to register built-in classifier appraisal engine"
            );
        }
        runtime
    }

    pub fn orchestrator(&self) -> &crate::expression::orchestrator::ExpressionOrchestrator {
        &self.orchestrator
    }

    pub async fn attach_db(&self, db: DatabaseConnection) -> anyhow::Result<()> {
        self.writer.start(db).await
    }

    pub async fn shutdown(&self) -> anyhow::Result<()> {
        let extensions = self.extensions.shutdown().await;
        let writer = self.writer.shutdown().await;
        extensions.and(writer)
    }

    pub fn dialogue_policy(&self) -> &DialoguePolicyResourceSection {
        &self.dialogue_policy
    }

    pub async fn observe_context_user(
        &self,
        context: &crate::modules::memory::context::ContextService,
        generation: &crate::modules::memory::context::GenerationContext,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        let input = context.prepare_user_appraisal(generation).await?;
        self.interpret_user_appraisal(input).await
    }

    pub(crate) async fn interpret_user_appraisal(
        &self,
        input: crate::modules::memory::context::AppraisalInput,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        use crate::modules::memory::context::APPRAISAL_INTERPRETER_VERSION;
        anyhow::ensure!(
            input.policy().interpreter_version == APPRAISAL_INTERPRETER_VERSION,
            "appraisal interpreter version unavailable"
        );
        let owner = input.binding().owner_id.to_string();
        let ctx = AppraisalContext {
            channel_id: &input.lease.source().channel_id,
            user_id: &owner,
            user_text: input.text(),
            now: input.effective_at(),
            policy: &input.policy().affect,
        };
        let mut drafts = RuleBasedAppraisalEngine.appraise_user_input(&ctx).await?;
        let classifier = TextClassifierAppraisalEngine::new(input.policy().lexicons.clone());
        drafts.extend(classifier.appraise_user_input(&ctx).await?);
        let extensions = tokio::time::timeout(
            StdDuration::from_millis(input.policy().interpretation_timeout_ms),
            self.extensions.appraise_verified_user_input(
                &ctx,
                &input.policy().approved_interpreters,
                self.external_plugin_timeout(),
            ),
        )
        .await
        .map_err(|_| anyhow::anyhow!("appraisal interpretation deadline exceeded"))??;
        drafts.extend(extensions);
        self.writer.submit(input, drafts).await
    }

    pub async fn rebuild_relationship(
        &self,
        context: &crate::modules::memory::context::ContextService,
        owner: uuid::Uuid,
        operation_id: uuid::Uuid,
        after: Option<uuid::Uuid>,
        limit: u16,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalRebuildPage> {
        use crate::modules::memory::context::ContextError;
        tokio::time::timeout(StdDuration::from_secs(30), async {
            let initial = context
                .begin_rebuild(owner, operation_id, after, limit)
                .await?;
            if initial.pending == 0 {
                return Ok(initial);
            }
            for _ in 0..limit {
                let Some(input) = context.claim_rebuild(owner, operation_id).await? else {
                    break;
                };
                let claim = input.rebuild.clone().expect("claimed rebuild input");
                match Box::pin(self.interpret_user_appraisal(input)).await {
                    Ok(_) => (),
                    Err(error)
                        if error
                            .downcast_ref::<ContextError>()
                            .is_some_and(|e| matches!(e, ContextError::Revoked(_))) =>
                    {
                        context.skip_rebuild_claim(&claim).await?
                    }
                    Err(error) => return Err(error),
                }
            }
            context
                .begin_rebuild(owner, operation_id, after, limit)
                .await
        })
        .await
        .map_err(|_| ContextError::CommitUnknownOperation { operation_id })?
    }

    pub async fn submit_appraisal(
        &self,
        input: crate::modules::memory::context::AppraisalInput,
        drafts: Vec<AppraisalEvent>,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        self.writer.submit(input, drafts).await
    }

    pub async fn observe_context_recall(
        &self,
        context: &crate::modules::memory::context::ContextService,
        generation: &crate::modules::memory::context::GenerationContext,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        let input = context.prepare_recall_appraisal(generation).await?;
        let drafts = input
            .recalls()
            .iter()
            .enumerate()
            .map(|(index, recall)| {
                let hint = &recall.affect_hint;
                let frustration = hint
                    .frustration_risk_delta
                    .unwrap_or_default()
                    .clamp(-0.04, 0.04);
                AppraisalEvent::new(
                    format!("memory_recall_{index}"),
                    AppraisalSource::Runtime,
                    AppraisalTarget::Dialogue,
                    recall.confidence,
                    AppraisalScope::User,
                    input.effective_at(),
                    &input.policy().affect,
                    AffectDeltas {
                        valence: hint.valence_delta.unwrap_or_default().clamp(-0.05, 0.05),
                        arousal: hint.arousal_delta.unwrap_or_default().clamp(-0.04, 0.04),
                        calmness: -frustration,
                        engagement: hint.engagement_delta.unwrap_or_default().clamp(-0.08, 0.08),
                        trust: hint.trust_delta.unwrap_or_default().clamp(-0.02, 0.02),
                        ..AffectDeltas::default()
                    },
                    "memory_recall",
                )
            })
            .collect();
        self.writer.submit(input, drafts).await
    }

    pub async fn observe_committed_response(
        &self,
        context: &crate::modules::memory::context::ContextService,
        binding: &crate::modules::memory::context::ContextBinding,
        response_id: uuid::Uuid,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        let input = context
            .prepare_committed_response_appraisal(binding, response_id)
            .await?;
        let owner = binding.owner_id.to_string();
        let drafts = super::affect::appraise_assistant_response(
            AffectAssistantResponse {
                channel_id: &input.lease.source().channel_id,
                user_id: &owner,
                response_text: input.text(),
                route: "response_committed",
                used_tools: false,
                response_was_fallback: false,
            },
            input.effective_at(),
            &input.policy().affect,
        );
        self.writer.submit(input, drafts).await
    }

    pub async fn observe_execution_completion(
        &self,
        context: &crate::modules::memory::context::ContextService,
        binding: &crate::modules::memory::context::ContextBinding,
        effect_id: uuid::Uuid,
    ) -> anyhow::Result<crate::modules::memory::context::AppraisalReceipt> {
        let input = context
            .prepare_execution_appraisal(binding, effect_id)
            .await?;
        // Status is a canonical fact, not evidence of user satisfaction. Keep
        // the interpretation neutral until a versioned policy defines more.
        let event = AppraisalEvent::new(
            format!("execution_{}", input.text()),
            AppraisalSource::Runtime,
            AppraisalTarget::Runtime,
            1.0,
            AppraisalScope::Turn,
            input.effective_at(),
            &input.policy().affect,
            AffectDeltas::default(),
            "execution_terminal",
        );
        self.writer.submit(input, vec![event]).await
    }

    pub fn register_external_plugin(
        &self,
        plugin: Arc<dyn ExternalExpressionPlugin>,
    ) -> anyhow::Result<()> {
        self.extensions.register_external_plugin(plugin)
    }

    pub async fn unregister_external_plugin(&self, name: &str) -> anyhow::Result<bool> {
        self.extensions.unregister_external_plugin(name).await
    }

    pub fn register_appraisal_engine(
        &self,
        plugin: Arc<dyn AppraisalEnginePlugin>,
    ) -> anyhow::Result<()> {
        self.extensions.register_appraisal_engine(plugin)
    }

    pub fn unregister_appraisal_engine(&self, name: &str) -> bool {
        self.extensions.unregister_appraisal_engine(name)
    }

    pub fn register_expression_planner(
        &self,
        plugin: Arc<dyn ExpressionPlannerPlugin>,
    ) -> anyhow::Result<()> {
        self.extensions.register_planner(plugin)
    }

    pub fn unregister_expression_planner(&self, name: &str) -> bool {
        self.extensions.unregister_planner(name)
    }

    pub fn register_expression_safety_policy(
        &self,
        plugin: Arc<dyn ExpressionSafetyPolicyPlugin>,
    ) -> anyhow::Result<()> {
        self.extensions.register_safety_policy(plugin)
    }

    pub fn unregister_expression_safety_policy(&self, name: &str) -> bool {
        self.extensions.unregister_safety_policy(name)
    }

    pub fn extension_summary(&self) -> super::extension::ExpressionExtensionSummary {
        self.extensions.summary()
    }

    pub async fn plan(&self, input: ExpressionInput) -> ExpressionPlan {
        self.plan_with_snapshot(
            input,
            super::affect::baseline_snapshot(&self.preview_affect),
        )
        .await
    }

    pub async fn plan_with_context(
        &self,
        context: &crate::modules::memory::context::ContextService,
        generation: &crate::modules::memory::context::GenerationContext,
        mut input: ExpressionInput,
    ) -> anyhow::Result<ExpressionPlan> {
        use crate::modules::memory::context::ContextUse;
        let binding = generation.lease().binding();
        context
            .validate(&binding, ContextUse::OutputAdmission)
            .await?;
        anyhow::ensure!(
            input.user_id == binding.owner_id.to_string()
                && input.channel_id == generation.source().channel_id,
            "expression changed original identity"
        );
        let projection = generation
            .affect()
            .ok_or_else(|| anyhow::anyhow!("expression has no frozen affect projection"))?;
        let affect = projection.snapshot();
        input.user_state = super::types::ExpressionUserState {
            frustration: ((-affect.affect.valence).max(0.0)
                + (affect.affect.arousal - 0.55).max(0.0) * 0.5)
                .clamp(0.0, 1.0),
            engagement: affect.social.engagement.clamp(0.0, 1.0),
        };
        input.memory_context = Some(generation.all_materialized_memory());
        let plan = self
            .plan_with_snapshot(input, projection.snapshot().clone())
            .await;
        context
            .validate(&binding, ContextUse::OutputAdmission)
            .await?;
        Ok(plan)
    }

    async fn plan_with_snapshot(
        &self,
        input: ExpressionInput,
        affect: AffectSnapshot,
    ) -> ExpressionPlan {
        if !self.policy.enabled {
            return self.disabled_plan();
        }
        let mut intent = self.plan_intent(&input, &affect);
        self.extensions
            .apply_intent_planners(&input, &affect, &mut intent, self.external_plugin_timeout())
            .await;
        let stance = regulate_expression(
            &affect,
            &intent.social_function,
            &intent.style,
            &self.regulation,
        );
        let mut plan = self.realize_intent(&input, &intent, &stance);

        let ctx = ExpressionPlanningContext {
            input: &input,
            affect: &affect,
            stance: &stance,
        };
        self.extensions
            .apply_planners(&ctx, &mut plan, self.external_plugin_timeout())
            .await;
        self.extensions
            .apply_safety_policies(&ctx, &mut plan, self.external_plugin_timeout())
            .await;
        apply_builtin_safety_policy(&self.policy, &self.safety_state, &input, &mut plan);
        if let Err(error) = validate_expression_plan(&plan) {
            tracing::warn!(
                error = ?error,
                plan_id = %plan.id,
                "expression plan validation failed after plugins; clamping unsafe values"
            );
            clamp_expression_plan(&mut plan);
        }
        plan
    }

    fn plan_intent(&self, input: &ExpressionInput, affect: &AffectSnapshot) -> ExpressionIntent {
        let mut intent = base_intent_from_dialogue_act(&input.dialogue_act);

        let dialogue_act = input.dialogue_act.trim().to_ascii_lowercase();
        match dialogue_act.as_str() {
            "apologize" | "apology" => {
                intent.intent = "respectful_apology".to_string();
                intent.social_function = "apologize".to_string();
                intent.style = "gentle".to_string();
                intent.intensity = intent.intensity.min(0.34);
            }
            "warn" | "warning" => {
                intent.intent = "clear_warning".to_string();
                intent.social_function = "warn".to_string();
                intent.style = "serious".to_string();
                intent.intensity = intent.intensity.max(0.42);
                intent.priority = ExpressionPriority::High;
                intent.safety_class = ExpressionSafetyClass::MediumRisk;
            }
            "explain" | "technical_explain" => {
                intent.intent = "calm_explanation".to_string();
                intent.social_function = "explain".to_string();
                intent.style = "calm".to_string();
                intent.intensity = intent.intensity.min(0.36);
            }
            "comfort" | "support" => {
                intent.intent = "gentle_comfort".to_string();
                intent.social_function = "comfort".to_string();
                intent.style = "gentle".to_string();
                intent.intensity = intent.intensity.min(0.34);
            }
            "celebrate" => {
                intent.intent = "warm_celebration".to_string();
                intent.social_function = "celebrate".to_string();
                intent.style = "cheerful".to_string();
                intent.intensity = intent.intensity.max(0.48);
            }
            "decline" | "refuse" => {
                intent.intent = "respectful_decline".to_string();
                intent.social_function = "decline".to_string();
                intent.style = "gentle".to_string();
                intent.intensity = intent.intensity.min(0.3);
            }
            "focus" | "tool_result" => {
                intent.intent = "focused_response".to_string();
                intent.social_function = "focus".to_string();
                intent.style = "calm".to_string();
                intent.intensity = intent.intensity.min(0.28);
            }
            _ => {}
        }

        let content_tone = input.content_tone.trim().to_ascii_lowercase();
        match content_tone.as_str() {
            "technical" | "precise" => {
                if !matches!(intent.social_function.as_str(), "warn" | "apologize") {
                    intent.social_function = "explain".to_string();
                    intent.style = "calm".to_string();
                    intent.intent = "calm_explanation".to_string();
                }
                intent.intensity = intent.intensity.min(0.36);
            }
            "serious" | "safety" => {
                intent.style = "serious".to_string();
                intent.intensity = intent.intensity.min(0.4);
            }
            "concise" | "minimal" => {
                intent.social_function = "focus".to_string();
                intent.style = "calm".to_string();
                intent.intent = "minimal_clear_response".to_string();
                intent.intensity = intent.intensity.min(0.24);
            }
            "playful" => {
                if input.user_state.frustration < 0.35 && !input.safety_context.active_task_serious
                {
                    intent.style = "cheerful".to_string();
                    intent.intensity = (intent.intensity + 0.06).min(0.55);
                }
            }
            _ => {}
        }

        if input.conversation_context.response_was_fallback {
            intent.intent = "respectful_recovery".to_string();
            intent.social_function = "apologize".to_string();
            intent.style = "gentle".to_string();
            intent.intensity = intent.intensity.min(0.3);
        }

        if input.conversation_context.used_tools || input.constraints.require_clarity {
            if !matches!(
                intent.social_function.as_str(),
                "warn" | "apologize" | "decline"
            ) {
                intent.intent = "focused_response".to_string();
                intent.social_function = "focus".to_string();
                intent.style = "calm".to_string();
                intent.intensity = intent.intensity.min(0.3);
            }
        }

        if !input.constraints.allow_playful && intent.social_function == "celebrate" {
            intent.intent = "warm_response".to_string();
            intent.social_function = "acknowledge".to_string();
            intent.style = "gentle".to_string();
            intent.intensity = intent.intensity.min(0.34);
        }

        if let Some(max_intensity) = input.constraints.max_intensity {
            intent.intensity = intent.intensity.min(max_intensity.clamp(0.0, 1.0));
        }

        if input.user_state.frustration >= 0.45 {
            intent.intent = "calm_supportive_response".to_string();
            intent.social_function = if intent.social_function == "apologize" {
                "apologize".to_string()
            } else {
                "focus".to_string()
            };
            intent.style = "calm".to_string();
            intent.intensity = intent.intensity.min(0.28);
        }

        if input.safety_context.active_task_serious {
            intent.style = if intent.social_function == "warn" {
                "serious".to_string()
            } else {
                "calm".to_string()
            };
            intent.intensity = intent.intensity.min(0.32);
        }

        let memory_guidance = memory_expression_guidance(input);
        if memory_guidance.prefers_structured || memory_guidance.prefers_direct {
            if !matches!(
                intent.social_function.as_str(),
                "warn" | "apologize" | "decline" | "comfort"
            ) {
                intent.intent = "focused_response".to_string();
                intent.social_function = "focus".to_string();
                intent.style = "calm".to_string();
            }
            intent.intensity = intent.intensity.min(0.30);
        }
        if memory_guidance.calm_supportive {
            intent.intent = "calm_supportive_response".to_string();
            intent.style = "calm".to_string();
            if !matches!(intent.social_function.as_str(), "warn" | "apologize") {
                intent.social_function = "focus".to_string();
            }
            intent.intensity = intent.intensity.min(0.28);
        }
        if memory_guidance.project_focus && !matches!(intent.social_function.as_str(), "warn") {
            intent.style = "calm".to_string();
            intent.intensity = intent.intensity.min(0.34);
        }
        if memory_guidance.avoid_playful && intent.social_function == "celebrate" {
            intent.intent = "warm_response".to_string();
            intent.social_function = "acknowledge".to_string();
            intent.style = "gentle".to_string();
            intent.intensity = intent.intensity.min(0.32);
        }

        if input.constraints.prefer_minimal
            || input.safety_context.minimal_expression
            || input.safety_context.night_mode
            || memory_guidance.prefers_minimal
        {
            intent.intent = "minimal_clear_response".to_string();
            intent.social_function = "focus".to_string();
            intent.style = "calm".to_string();
            intent.intensity = intent.intensity.min(0.22);
        }

        if affect.resource.fatigue > 0.65 {
            intent.intensity = intent.intensity.min(0.26);
        }

        intent.intensity = intent.intensity.clamp(0.0, 1.0);
        intent
    }

    fn realize_intent(
        &self,
        input: &ExpressionInput,
        intent: &ExpressionIntent,
        stance: &ExpressiveStance,
    ) -> ExpressionPlan {
        let style_name = self.resolve_style_name(intent, stance);
        let style = self.styles.get(&style_name);
        let prosody = apply_stance_to_prosody(
            style
                .map(ExpressionStyleSection::prosody)
                .unwrap_or_else(ProsodyControls::default),
            &stance,
        );
        let voice_profile = style.and_then(|style| style.voice_profile.clone());

        let intensity = expression_intensity(intent.intensity, &stance, &self.policy);
        let speech = input.voice_output.then(|| {
            let speech = SpeechExpression {
                style: style_name.clone(),
                intensity,
                voice_profile,
                prosody,
            };
            input
                .tts_capabilities
                .as_ref()
                .map(|capabilities| adapt_speech_to_tts_capabilities(speech.clone(), capabilities))
                .unwrap_or(speech)
        });

        let device_context = input.effective_device_context();
        let timeline = if self.policy.auto_motion_enabled
            && input.hardware_control
            && device_context.supports_motion
            && input.safety_context.motion_allowed
            && !input.safety_context.minimal_expression
        {
            motion_timeline(
                &intent.social_function,
                intensity * stance.motion_scale,
                input.expression_capabilities.as_ref(),
                &self.policy,
            )
        } else {
            Vec::new()
        };

        ExpressionPlan {
            id: uuid::Uuid::new_v4(),
            intent: intent.intent.clone(),
            social_function: intent.social_function.clone(),
            style: style_name,
            intensity,
            stance: stance.clone(),
            priority: intent.priority,
            interruptible: intent.interruptible,
            safety_class: intent.safety_class,
            speech,
            timeline,
            safety_modifications: Vec::new(),
            fallback: FallbackPolicy::default(),
        }
    }

    pub async fn speech_for_text(&self, text: &str) -> SpeechExpression {
        self.speech_for_text_for_user(text, "", "", "respond", "neutral")
            .await
    }

    pub async fn speech_for_context(
        &self,
        context: &crate::modules::memory::context::ContextService,
        generation: &crate::modules::memory::context::GenerationContext,
        mut input: ExpressionInput,
        sentence: bool,
    ) -> anyhow::Result<SpeechExpression> {
        if sentence {
            apply_sentence_speech_overrides(&mut input);
        }
        Ok(self
            .plan_with_context(context, generation, input)
            .await?
            .speech
            .unwrap_or_else(|| self.default_speech()))
    }

    pub async fn speech_for_expression_input(&self, input: ExpressionInput) -> SpeechExpression {
        self.plan(input)
            .await
            .speech
            .unwrap_or_else(|| self.default_speech())
    }

    pub async fn speech_for_sentence(&self, mut input: ExpressionInput) -> SpeechExpression {
        apply_sentence_speech_overrides(&mut input);
        self.speech_for_expression_input(input).await
    }

    pub async fn speech_for_text_for_user(
        &self,
        text: &str,
        channel_id: &str,
        user_id: &str,
        dialogue_act: &str,
        content_tone: &str,
    ) -> SpeechExpression {
        self.speech_for_sentence(ExpressionInput {
            response_text: text.to_string(),
            route: None,
            channel_id: channel_id.to_string(),
            user_id: user_id.to_string(),
            dialogue_act: dialogue_act.to_string(),
            content_tone: content_tone.to_string(),
            user_state: Default::default(),
            device_context: Default::default(),
            safety_context: Default::default(),
            conversation_context: Default::default(),
            constraints: Default::default(),
            memory_context: None,
            voice_output: true,
            hardware_control: false,
            tts_capabilities: None,
            expression_capabilities: None,
        })
        .await
    }

    fn default_speech(&self) -> SpeechExpression {
        SpeechExpression {
            style: self.policy.default_style.clone(),
            intensity: 0.3,
            voice_profile: self
                .styles
                .get(&self.policy.default_style)
                .and_then(|style| style.voice_profile.clone()),
            prosody: self
                .styles
                .get(&self.policy.default_style)
                .map(ExpressionStyleSection::prosody)
                .unwrap_or_default(),
        }
    }

    fn resolve_style_name(&self, intent: &ExpressionIntent, stance: &ExpressiveStance) -> String {
        let mut candidate = stance.style_hint.as_deref().unwrap_or(&intent.style);
        if !matches!(intent.social_function.as_str(), "warn" | "apologize") {
            if stance.expressed_valence > 0.22 && stance.warmth > 0.65 {
                candidate = "cheerful";
            } else if stance.expressed_arousal < 0.34 && stance.strategy != "careful_warmth" {
                candidate = "calm";
            }
        }

        if self.styles.contains_key(candidate) {
            candidate.to_string()
        } else if self.styles.contains_key(&self.policy.default_style) {
            self.policy.default_style.clone()
        } else {
            "neutral".to_string()
        }
    }

    fn disabled_plan(&self) -> ExpressionPlan {
        ExpressionPlan {
            id: uuid::Uuid::new_v4(),
            intent: "none".to_string(),
            social_function: "none".to_string(),
            style: "neutral".to_string(),
            intensity: 0.0,
            stance: ExpressiveStance {
                strategy: "disabled".to_string(),
                max_intensity: 0.0,
                motion_scale: 0.0,
                reasons: vec!["expression_disabled".to_string()],
                ..ExpressiveStance::default()
            },
            priority: ExpressionPriority::Low,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
            speech: None,
            timeline: Vec::new(),
            safety_modifications: Vec::new(),
            fallback: FallbackPolicy::default(),
        }
    }

    fn external_plugin_timeout(&self) -> StdDuration {
        StdDuration::from_millis(self.policy.external_plugin_timeout_ms.max(1))
    }
}

fn base_intent_from_dialogue_act(dialogue_act: &str) -> ExpressionIntent {
    match dialogue_act.trim().to_ascii_lowercase().as_str() {
        "apologize" | "apology" => ExpressionIntent {
            intent: "respectful_apology".to_string(),
            social_function: "apologize".to_string(),
            style: "gentle".to_string(),
            intensity: 0.32,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "warn" | "warning" => ExpressionIntent {
            intent: "clear_warning".to_string(),
            social_function: "warn".to_string(),
            style: "serious".to_string(),
            intensity: 0.45,
            priority: ExpressionPriority::High,
            interruptible: true,
            safety_class: ExpressionSafetyClass::MediumRisk,
        },
        "celebrate" => ExpressionIntent {
            intent: "warm_celebration".to_string(),
            social_function: "celebrate".to_string(),
            style: "cheerful".to_string(),
            intensity: 0.52,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "invite" | "ask" => ExpressionIntent {
            intent: "attentive_invitation".to_string(),
            social_function: "invite".to_string(),
            style: "gentle".to_string(),
            intensity: 0.36,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "explain" | "technical_explain" => ExpressionIntent {
            intent: "calm_explanation".to_string(),
            social_function: "explain".to_string(),
            style: "calm".to_string(),
            intensity: 0.34,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "comfort" | "support" => ExpressionIntent {
            intent: "gentle_comfort".to_string(),
            social_function: "comfort".to_string(),
            style: "gentle".to_string(),
            intensity: 0.32,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "decline" | "refuse" => ExpressionIntent {
            intent: "respectful_decline".to_string(),
            social_function: "decline".to_string(),
            style: "gentle".to_string(),
            intensity: 0.3,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        "focus" | "tool_result" => ExpressionIntent {
            intent: "focused_response".to_string(),
            social_function: "focus".to_string(),
            style: "calm".to_string(),
            intensity: 0.28,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
        _ => ExpressionIntent {
            intent: "warm_response".to_string(),
            social_function: "acknowledge".to_string(),
            style: "gentle".to_string(),
            intensity: 0.38,
            priority: ExpressionPriority::Normal,
            interruptible: true,
            safety_class: ExpressionSafetyClass::LowRisk,
        },
    }
}

fn expression_intensity(
    base: f32,
    stance: &ExpressiveStance,
    policy: &ExpressionPolicySection,
) -> f32 {
    let arousal_offset = stance.expressed_arousal - 0.35;
    let adjusted = base + stance.expressed_valence.max(0.0) * 0.08
        - (-stance.expressed_valence).max(0.0) * 0.04
        + arousal_offset * 0.08
        + (stance.warmth - 0.55) * 0.04;

    (adjusted * stance.intensity_scale)
        .min(policy.max_expression_intensity)
        .min(stance.max_intensity)
        .clamp(0.0, 1.0)
}

fn apply_stance_to_prosody(
    mut prosody: ProsodyControls,
    stance: &ExpressiveStance,
) -> ProsodyControls {
    let arousal_offset = stance.expressed_arousal - 0.35;
    prosody.rate = (prosody.rate + arousal_offset * 0.06 + stance.rate_offset).clamp(0.5, 2.0);
    prosody.pitch_shift = (prosody.pitch_shift + stance.expressed_valence * 0.025).clamp(-1.0, 1.0);
    prosody.energy = (prosody.energy
        + stance.expressed_valence * 0.04
        + arousal_offset * 0.08
        + (stance.warmth - 0.55) * 0.03
        + stance.energy_offset)
        .clamp(0.0, 1.0);
    prosody.pause_bias = (prosody.pause_bias
        + (-stance.expressed_valence).max(0.0) * 0.04
        + stance.pause_bias_offset)
        .clamp(-1.0, 1.0);
    prosody
}

fn adapt_speech_to_tts_capabilities(
    mut speech: SpeechExpression,
    capabilities: &TtsCapabilities,
) -> SpeechExpression {
    if !capabilities.supports_style {
        speech.style = "neutral".to_string();
    }
    if !capabilities.supports_intensity {
        speech.intensity = 0.0;
    }
    if !capabilities.supports_reference_voice {
        speech.voice_profile = None;
    }
    if !capabilities.supports_rate {
        speech.prosody.rate = 1.0;
    } else {
        speech.prosody.rate = speech.prosody.rate.clamp(
            capabilities.prosody_limits.min_rate,
            capabilities.prosody_limits.max_rate,
        );
    }
    if !capabilities.supports_pitch {
        speech.prosody.pitch_shift = 0.0;
    } else {
        speech.prosody.pitch_shift = speech.prosody.pitch_shift.clamp(
            capabilities.prosody_limits.min_pitch_shift,
            capabilities.prosody_limits.max_pitch_shift,
        );
    }
    if !capabilities.supports_energy {
        speech.prosody.energy = 0.5;
    } else {
        speech.prosody.energy = speech.prosody.energy.clamp(
            capabilities.prosody_limits.min_energy,
            capabilities.prosody_limits.max_energy,
        );
    }
    if !capabilities.supports_pause {
        speech.prosody.pause_bias = 0.0;
    } else {
        speech.prosody.pause_bias = speech.prosody.pause_bias.clamp(
            capabilities.prosody_limits.min_pause_bias,
            capabilities.prosody_limits.max_pause_bias,
        );
    }
    speech
}

fn motion_timeline(
    social_function: &str,
    intensity: f32,
    capabilities: Option<&ExpressionCapabilitySnapshot>,
    policy: &ExpressionPolicySection,
) -> Vec<ExpressionTimelineAction> {
    let intensity = intensity
        .min(policy.max_motion_intensity)
        .clamp(0.0, policy.max_motion_intensity.max(0.0));
    if intensity <= 0.05 || social_function == "warn" {
        return Vec::new();
    }

    let action = match social_function {
        "apologize" => "small_bow",
        "celebrate" => "small_nod",
        "invite" => "look_at_user",
        _ => "small_nod",
    };

    let timeline_action = ExpressionTimelineAction {
        at: "speech_start".to_string(),
        channel: "motion".to_string(),
        action: action.to_string(),
        intensity,
        duration_ms: 800,
        params: serde_json::json!({}),
    };

    match capabilities {
        Some(capabilities) if capabilities.supports(&timeline_action) => vec![timeline_action],
        _ => Vec::new(),
    }
}

fn apply_builtin_safety_policy(
    policy: &ExpressionPolicySection,
    safety_state: &ExpressionSafetyRuntimeState,
    input: &ExpressionInput,
    plan: &mut ExpressionPlan,
) {
    let mut modifications = Vec::new();
    let safety = &input.safety_context;
    let device = input.effective_device_context();
    let expression_intensity_limit = policy
        .max_expression_intensity
        .min(
            safety
                .max_expression_intensity
                .unwrap_or(1.0)
                .clamp(0.0, 1.0),
        )
        .min(
            input
                .constraints
                .max_intensity
                .unwrap_or(1.0)
                .clamp(0.0, 1.0),
        );
    let motion_intensity_limit = policy
        .max_motion_intensity
        .min(safety.max_motion_intensity.unwrap_or(1.0).clamp(0.0, 1.0))
        .min(
            input
                .constraints
                .max_motion_intensity
                .unwrap_or(1.0)
                .clamp(0.0, 1.0),
        )
        .min(memory_motion_intensity_limit(input).unwrap_or(1.0));
    let night_or_minimal =
        policy.night_mode_minimal_expression || safety.night_mode || safety.minimal_expression;

    let before_intensity = plan.intensity;
    plan.intensity = plan.intensity.clamp(0.0, expression_intensity_limit);
    if (plan.intensity - before_intensity).abs() > f32::EPSILON {
        modifications.push(safety_modification(
            "builtin_expression_safety",
            "intensity",
            "expression_intensity_cap",
            Some(serde_json::json!(before_intensity)),
            Some(serde_json::json!(plan.intensity)),
        ));
    }

    if let Some(speech) = &mut plan.speech {
        let before = speech.intensity;
        speech.intensity = speech.intensity.clamp(0.0, expression_intensity_limit);
        if night_or_minimal {
            speech.intensity = speech.intensity.min(0.25);
        }
        if (speech.intensity - before).abs() > f32::EPSILON {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                "speech.intensity",
                if night_or_minimal {
                    "minimal_expression_speech_cap"
                } else {
                    "expression_intensity_cap"
                },
                Some(serde_json::json!(before)),
                Some(serde_json::json!(speech.intensity)),
            ));
        }

        if night_or_minimal {
            speech.prosody.energy = speech.prosody.energy.min(0.35);
            speech.prosody.rate = speech.prosody.rate.min(1.0);
            speech.prosody.pause_bias = speech.prosody.pause_bias.max(0.08);
        }
        if let Some(volume_limit) = safety.volume_limit {
            let before = speech.prosody.energy;
            speech.prosody.energy = speech.prosody.energy.min(volume_limit.clamp(0.0, 1.0));
            if (speech.prosody.energy - before).abs() > f32::EPSILON {
                modifications.push(safety_modification(
                    "builtin_expression_safety",
                    "speech.prosody.energy",
                    "volume_limit_energy_cap",
                    Some(serde_json::json!(before)),
                    Some(serde_json::json!(speech.prosody.energy)),
                ));
            }
        }
    }

    if night_or_minimal && !plan.timeline.is_empty() {
        let before = serde_json::json!(plan.timeline.len());
        plan.timeline.clear();
        modifications.push(safety_modification(
            "builtin_expression_safety",
            "timeline",
            if safety.night_mode {
                "night_mode_minimal_expression"
            } else {
                "minimal_expression"
            },
            Some(before),
            Some(serde_json::json!(0)),
        ));
        plan.safety_modifications.extend(modifications);
        return;
    }

    if (!policy.auto_motion_enabled || !safety.motion_allowed)
        && plan
            .timeline
            .iter()
            .any(|action| action.channel == "motion")
    {
        let before = serde_json::json!(plan.timeline.len());
        plan.timeline.retain(|action| action.channel != "motion");
        modifications.push(safety_modification(
            "builtin_expression_safety",
            "timeline",
            if !policy.auto_motion_enabled {
                "auto_motion_disabled"
            } else {
                "motion_not_allowed"
            },
            Some(before),
            Some(serde_json::json!(plan.timeline.len())),
        ));
    }

    let adapter_state = input
        .expression_capabilities
        .as_ref()
        .map(|capabilities| &capabilities.current_state);
    if device.thermal_limit
        || adapter_state
            .map(|state| state.busy || state.thermal_limit)
            .unwrap_or(false)
    {
        let before = serde_json::json!(plan.timeline.len());
        plan.timeline.clear();
        modifications.push(safety_modification(
            "builtin_expression_safety",
            "timeline",
            "adapter_unavailable",
            Some(before),
            Some(serde_json::json!(0)),
        ));
        plan.safety_modifications.extend(modifications);
        return;
    }

    let mut kept = Vec::with_capacity(plan.timeline.len());
    for (index, mut action) in plan.timeline.drain(..).enumerate() {
        let path = format!("timeline[{index}]");

        if action.channel == "motion" && !policy.allowed_motion_actions.contains(&action.action) {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                path,
                "motion_action_not_allowlisted",
                Some(serde_json::json!(action.action)),
                None,
            ));
            continue;
        }

        if action.channel == "motion" && !device.supports_motion {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                path,
                "device_motion_unavailable",
                Some(serde_json::json!(action.action)),
                None,
            ));
            continue;
        }

        if safety.active_task_serious
            && action.channel == "motion"
            && !matches!(plan.social_function.as_str(), "warn" | "apologize")
        {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                path,
                "serious_task_motion_suppressed",
                Some(serde_json::json!(action.action)),
                None,
            ));
            continue;
        }

        let capability = input
            .expression_capabilities
            .as_ref()
            .and_then(|capabilities| capabilities.capability_for(&action));
        if input.hardware_control
            && capability
                .map(|capability| !capability.supported)
                .unwrap_or(true)
        {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                path,
                "action_not_supported_by_adapter",
                Some(serde_json::json!(action.action)),
                None,
            ));
            continue;
        }

        if let Some(capability) = capability {
            if capability
                .safety_class
                .map(|safety_class| risk_rank(safety_class) > risk_rank(plan.safety_class))
                .unwrap_or(false)
            {
                modifications.push(safety_modification(
                    "builtin_expression_safety",
                    path,
                    "action_safety_class_exceeds_plan",
                    Some(serde_json::json!(action.action)),
                    None,
                ));
                continue;
            }

            if plan.interruptible && capability.interruptible == Some(false) {
                modifications.push(safety_modification(
                    "builtin_expression_safety",
                    path,
                    "non_interruptible_action_removed",
                    Some(serde_json::json!(action.action)),
                    None,
                ));
                continue;
            }

            if let Some(max_frequency_per_min) = capability.max_frequency_per_min {
                if !safety_state.reserve_action_slot(input, &action, max_frequency_per_min) {
                    modifications.push(safety_modification(
                        "builtin_expression_safety",
                        path,
                        "max_frequency_per_min",
                        Some(serde_json::json!({
                            "action": action.action,
                            "limit": max_frequency_per_min,
                        })),
                        None,
                    ));
                    continue;
                }
            }
        }

        let before_intensity = action.intensity;
        action.intensity = action.intensity.min(motion_intensity_limit).clamp(0.0, 1.0);
        if let Some(max_intensity) = capability.and_then(|capability| capability.max_intensity) {
            action.intensity = action.intensity.min(max_intensity.clamp(0.0, 1.0));
        }
        let battery_saver = device.battery_saver
            || device
                .battery_level
                .map(|battery| battery <= 0.15)
                .unwrap_or(false)
            || adapter_state
                .map(|state| state.battery_saver)
                .unwrap_or(false);
        if battery_saver {
            action.intensity = action.intensity.min(0.25);
        }
        if (action.intensity - before_intensity).abs() > f32::EPSILON {
            modifications.push(safety_modification(
                "builtin_expression_safety",
                format!("{path}.intensity"),
                if battery_saver {
                    "battery_saver_intensity_cap"
                } else {
                    "motion_intensity_cap"
                },
                Some(serde_json::json!(before_intensity)),
                Some(serde_json::json!(action.intensity)),
            ));
        }

        let duration_limit = capability
            .and_then(|capability| capability.max_duration_ms)
            .unwrap_or(policy.max_action_duration_ms)
            .min(policy.max_action_duration_ms);
        if action.duration_ms > duration_limit {
            let before = action.duration_ms;
            action.duration_ms = duration_limit;
            modifications.push(safety_modification(
                "builtin_expression_safety",
                format!("{path}.duration_ms"),
                "action_duration_cap",
                Some(serde_json::json!(before)),
                Some(serde_json::json!(action.duration_ms)),
            ));
        }

        kept.push(action);
    }

    if kept.len() > policy.max_timeline_actions {
        let before = kept.len();
        kept.truncate(policy.max_timeline_actions);
        modifications.push(safety_modification(
            "builtin_expression_safety",
            "timeline",
            "max_timeline_actions",
            Some(serde_json::json!(before)),
            Some(serde_json::json!(kept.len())),
        ));
    }
    plan.timeline = kept;
    plan.safety_modifications.extend(modifications);
}

#[derive(Debug, Clone, Copy, Default)]
struct SentenceSpeechCue {
    dialogue_act: Option<&'static str>,
    content_tone: Option<&'static str>,
    max_intensity: Option<f32>,
    require_clarity: bool,
}

fn apply_sentence_speech_overrides(input: &mut ExpressionInput) {
    let cue = sentence_speech_cue(&input.response_text);

    if let Some(dialogue_act) = cue.dialogue_act {
        let can_use_positive_lift = !input.safety_context.active_task_serious
            && !input.safety_context.minimal_expression
            && !input.safety_context.night_mode
            && input.user_state.frustration < 0.35
            && input.constraints.allow_playful;
        let always_safe_override = matches!(dialogue_act, "warn" | "apologize" | "comfort");
        if always_safe_override || dialogue_act != "celebrate" || can_use_positive_lift {
            input.dialogue_act = dialogue_act.to_string();
        }
    }

    if let Some(content_tone) = cue.content_tone {
        if content_tone != "playful"
            || (!input.safety_context.active_task_serious
                && !input.safety_context.night_mode
                && input.constraints.allow_playful)
        {
            input.content_tone = content_tone.to_string();
        }
    }

    if cue.require_clarity {
        input.constraints.require_clarity = true;
    }
    if let Some(max_intensity) = cue.max_intensity {
        input.constraints.max_intensity = Some(
            input
                .constraints
                .max_intensity
                .unwrap_or(1.0)
                .min(max_intensity.clamp(0.0, 1.0)),
        );
    }
}

fn sentence_speech_cue(text: &str) -> SentenceSpeechCue {
    let lower = text.to_ascii_lowercase();
    let compact = lower.trim();
    if compact.is_empty() {
        return SentenceSpeechCue::default();
    }

    let has_negative_guard = contains_any(
        compact,
        &[
            "not great",
            "not good",
            "not done",
            "not safe",
            "failed",
            "failure",
            "error",
        ],
    );

    if contains_any(
        compact,
        &[
            "danger",
            "unsafe",
            "warning",
            "be careful",
            "do not",
            "don't",
            "must not",
            "risk",
            "stop",
        ],
    ) {
        return SentenceSpeechCue {
            dialogue_act: Some("warn"),
            content_tone: Some("safety"),
            max_intensity: Some(0.4),
            require_clarity: true,
        };
    }

    if contains_any(
        compact,
        &[
            "sorry",
            "i apologize",
            "my mistake",
            "i was wrong",
            "that was wrong",
        ],
    ) {
        return SentenceSpeechCue {
            dialogue_act: Some("apologize"),
            content_tone: Some("serious"),
            max_intensity: Some(0.34),
            require_clarity: false,
        };
    }

    if contains_any(
        compact,
        &[
            "i understand",
            "that sounds",
            "frustrating",
            "i know this is hard",
            "i'm here",
            "you are not alone",
        ],
    ) {
        return SentenceSpeechCue {
            dialogue_act: Some("comfort"),
            content_tone: Some("supportive"),
            max_intensity: Some(0.34),
            require_clarity: false,
        };
    }

    if !has_negative_guard
        && (contains_any(
            compact,
            &[
                "great",
                "excellent",
                "nice",
                "good news",
                "it works",
                "it passed",
                "complete",
                "completed",
                "success",
                "congratulations",
            ],
        ) || compact.ends_with('!'))
    {
        return SentenceSpeechCue {
            dialogue_act: Some("celebrate"),
            content_tone: Some("playful"),
            max_intensity: Some(0.55),
            require_clarity: false,
        };
    }

    if contains_any(
        compact,
        &[
            "because",
            "therefore",
            "specifically",
            "for example",
            "api",
            "function",
            "config",
            "schema",
            "test",
            "step",
        ],
    ) {
        return SentenceSpeechCue {
            dialogue_act: Some("explain"),
            content_tone: Some("technical"),
            max_intensity: Some(0.36),
            require_clarity: true,
        };
    }

    SentenceSpeechCue::default()
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

#[derive(Debug, Clone, Copy, Default)]
struct MemoryExpressionGuidance {
    prefers_minimal: bool,
    prefers_structured: bool,
    prefers_direct: bool,
    avoid_playful: bool,
    calm_supportive: bool,
    project_focus: bool,
}

fn memory_expression_guidance(input: &ExpressionInput) -> MemoryExpressionGuidance {
    let Some(memory_context) = &input.memory_context else {
        return MemoryExpressionGuidance::default();
    };
    let mut guidance = MemoryExpressionGuidance::default();
    for snippet in memory_context
        .user_preferences
        .iter()
        .chain(memory_context.boundaries.iter())
    {
        let content = snippet.content.to_ascii_lowercase();
        guidance.prefers_minimal |= content.contains("concise")
            || content.contains("brief")
            || content.contains("minimal")
            || content.contains("less movement")
            || content.contains("do not move")
            || content.contains("don't move")
            || content.contains("少动")
            || content.contains("简洁");
        guidance.prefers_structured |= content.contains("structured")
            || content.contains("structure")
            || content.contains("step-by-step")
            || content.contains("bullet")
            || content.contains("分点")
            || content.contains("结构化");
        guidance.prefers_direct |= content.contains("direct")
            || content.contains("precise")
            || content.contains("implementation")
            || content.contains("具体")
            || content.contains("落地");
        guidance.avoid_playful |= content.contains("not playful")
            || content.contains("avoid playful")
            || content.contains("too exaggerated")
            || content.contains("not exaggerated")
            || content.contains("不要太夸张");
    }
    for snippet in &memory_context.affective_guidance {
        let content = snippet.content.to_ascii_lowercase();
        guidance.calm_supportive |= content.contains("calmer")
            || content.contains("calm")
            || content.contains("clearer")
            || content.contains("more specific")
            || content.contains("constructive guidance")
            || content.contains("deescalate");
    }
    guidance.project_focus = !memory_context.project_context.is_empty();
    guidance
}

fn memory_prefers_minimal_expression(input: &ExpressionInput) -> bool {
    memory_expression_guidance(input).prefers_minimal
}

fn memory_motion_intensity_limit(input: &ExpressionInput) -> Option<f32> {
    let memory_context = input.memory_context.as_ref()?;
    let mut limit: Option<f32> = None;
    for snippet in memory_context
        .user_preferences
        .iter()
        .chain(memory_context.boundaries.iter())
    {
        let content = snippet.content.to_ascii_lowercase();
        let candidate = if content.contains("do not move")
            || content.contains("don't move")
            || content.contains("no motion")
            || content.contains("别动")
            || content.contains("不要动")
        {
            Some(0.0)
        } else if content.contains("less movement")
            || content.contains("low intensity motion")
            || content.contains("not exaggerated")
            || content.contains("too exaggerated")
            || content.contains("少动")
            || content.contains("不要太夸张")
        {
            Some(0.45)
        } else {
            None
        };
        if let Some(candidate) = candidate {
            limit = Some(limit.map_or(candidate, |current| current.min(candidate)));
        }
    }
    limit
}

fn clamp_expression_plan(plan: &mut ExpressionPlan) {
    plan.intensity = plan.intensity.clamp(0.0, 1.0);
    if let Some(speech) = &mut plan.speech {
        speech.intensity = speech.intensity.clamp(0.0, 1.0);
    }
    for action in &mut plan.timeline {
        action.intensity = action.intensity.clamp(0.0, 1.0);
    }
}

impl ExpressionSafetyRuntimeState {
    fn reserve_action_slot(
        &self,
        input: &ExpressionInput,
        action: &ExpressionTimelineAction,
        max_frequency_per_min: u32,
    ) -> bool {
        if max_frequency_per_min == 0 {
            return false;
        }

        let now = Utc::now();
        let cutoff = now - Duration::seconds(60);
        let key = format!(
            "{}:{}:{}:{}",
            input.channel_id, input.user_id, action.channel, action.action
        );
        let mut history = self
            .action_history
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = history.entry(key).or_default();
        entries.retain(|timestamp| *timestamp >= cutoff);
        if entries.len() >= max_frequency_per_min as usize {
            return false;
        }
        entries.push(now);
        true
    }
}

fn risk_rank(safety_class: ExpressionSafetyClass) -> u8 {
    match safety_class {
        ExpressionSafetyClass::LowRisk => 0,
        ExpressionSafetyClass::MediumRisk => 1,
        ExpressionSafetyClass::HighRisk => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AffectPolicySection, ExpressionStyleSection};
    use crate::expression::{
        AffectDeltas, AppraisalDecay, AppraisalDecayKind, AppraisalEvent, AppraisalScope,
        AppraisalSource, AppraisalTarget, ExpressionActionCapability, ExpressionAdapterState,
        ExpressionPluginCapabilities, ExpressionPluginManifest, ExpressionPluginRequest,
        ExpressionPluginResponse, ExternalAppraisalEventDraft, ExternalExpressionPlugin,
    };
    use async_trait::async_trait;

    #[test]
    fn dialogue_act_maps_apology_to_gentle_intent() {
        let classification = base_intent_from_dialogue_act("apologize");
        assert_eq!(classification.social_function, "apologize");
        assert_eq!(classification.style, "gentle");
    }

    #[tokio::test]
    async fn dialogue_act_and_content_tone_steer_intent_before_realization() {
        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("calm".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let mut input =
            test_expression_input("Great, this API behavior can be explained this way.");
        input.dialogue_act = "explain".to_string();
        input.content_tone = "technical".to_string();

        let plan = runtime.plan(input).await;

        assert_eq!(plan.intent, "calm_explanation");
        assert_eq!(plan.social_function, "explain");
        assert_eq!(plan.style, "calm");
        assert!(plan.intensity < 0.42);
    }

    #[tokio::test]
    async fn affect_state_can_shift_expression_towards_cheerful() {
        let mut styles = BTreeMap::new();
        styles.insert("gentle".to_string(), ExpressionStyleSection::default());
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let now = Utc::now();
        let events = (0..3)
            .flat_map(|_| {
                super::super::appraisal::rule_based_user_appraisals(
                    "thank you, awesome",
                    now,
                    &runtime.preview_affect,
                )
            })
            .collect();
        let (affect, _) = super::super::affect::reduce_validated_events(
            uuid::Uuid::nil(),
            events,
            &runtime.preview_affect,
            now,
        );

        let plan = runtime
            .plan_with_snapshot(
                ExpressionInput {
                    response_text: "Okay.".to_string(),
                    route: Some("conversation".to_string()),
                    channel_id: "cli".to_string(),
                    user_id: "user".to_string(),
                    dialogue_act: "respond".to_string(),
                    content_tone: "neutral".to_string(),
                    user_state: Default::default(),
                    device_context: Default::default(),
                    safety_context: Default::default(),
                    conversation_context: Default::default(),
                    constraints: Default::default(),
                    memory_context: None,
                    voice_output: true,
                    hardware_control: false,
                    tts_capabilities: None,
                    expression_capabilities: None,
                },
                affect,
            )
            .await;

        assert_eq!(plan.style, "cheerful");
        assert!(plan.intensity > 0.38);
    }

    #[tokio::test]
    async fn regulation_prevents_negative_affect_from_overexpressing() {
        let mut styles = BTreeMap::new();
        styles.insert("gentle".to_string(), ExpressionStyleSection::default());
        styles.insert("calm".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let now = Utc::now();
        let events = (0..4)
            .flat_map(|_| {
                super::super::appraisal::rule_based_user_appraisals(
                    "incorrect, you got it wrong",
                    now,
                    &runtime.preview_affect,
                )
            })
            .collect();
        let (affect, _) = super::super::affect::reduce_validated_events(
            uuid::Uuid::nil(),
            events,
            &runtime.preview_affect,
            now,
        );

        let plan = runtime
            .plan_with_snapshot(
                ExpressionInput {
                    response_text: "I understand, let us look at it again.".to_string(),
                    route: Some("conversation".to_string()),
                    channel_id: "cli".to_string(),
                    user_id: "user".to_string(),
                    dialogue_act: "respond".to_string(),
                    content_tone: "neutral".to_string(),
                    user_state: Default::default(),
                    device_context: Default::default(),
                    safety_context: Default::default(),
                    conversation_context: Default::default(),
                    constraints: Default::default(),
                    memory_context: None,
                    voice_output: true,
                    hardware_control: true,
                    tts_capabilities: None,
                    expression_capabilities: None,
                },
                affect,
            )
            .await;

        assert!(
            plan.stance.expressed_valence
                >= -RegulationPolicySection::default().max_negative_expression
        );
        assert!(plan.intensity <= RegulationPolicySection::default().deescalated_max_intensity);
        assert!(
            plan.stance
                .reasons
                .iter()
                .any(|reason| reason == "negative_affect_regulation")
        );
    }

    #[tokio::test]
    async fn appraisal_engine_requires_persisted_implementation_approval() {
        struct ClassifierEngine;

        #[async_trait]
        impl AppraisalEnginePlugin for ClassifierEngine {
            fn name(&self) -> &str {
                "test_classifier_appraisal"
            }

            fn provenance_pin(&self) -> Option<String> {
                Some("1".repeat(64))
            }

            async fn appraise_user_input(
                &self,
                ctx: &AppraisalContext<'_>,
            ) -> anyhow::Result<Vec<AppraisalEvent>> {
                Ok(vec![AppraisalEvent::new(
                    "classifier_warm_signal",
                    AppraisalSource::UserMessage,
                    AppraisalTarget::Dialogue,
                    0.91,
                    AppraisalScope::Session,
                    ctx.now,
                    ctx.policy,
                    AffectDeltas {
                        valence: 0.2,
                        engagement: 0.05,
                        ..AffectDeltas::default()
                    },
                    "Classifier detected warm user tone",
                )])
            }
        }

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles: BTreeMap::new(),
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };
        runtime
            .register_appraisal_engine(Arc::new(ClassifierEngine))
            .unwrap();

        let ctx = AppraisalContext {
            channel_id: "cli",
            user_id: "user",
            user_text: "normal sentence",
            now: Utc::now(),
            policy: &runtime.preview_affect,
        };
        assert!(
            runtime
                .extensions
                .appraise_verified_user_input(&ctx, &BTreeMap::new(), StdDuration::from_millis(20))
                .await
                .is_err()
        );
        let approved = BTreeMap::from([("test_classifier_appraisal".into(), "1".repeat(64))]);
        let drafts = runtime
            .extensions
            .appraise_verified_user_input(&ctx, &approved, StdDuration::from_millis(20))
            .await
            .unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].kind, "classifier_warm_signal");
        assert_eq!(
            runtime.extension_summary().appraisal_engines,
            vec!["test_classifier_appraisal".to_string()]
        );
    }

    #[tokio::test]
    async fn external_abi_plugin_can_contribute_appraisal_and_intent() {
        struct AbiPlugin {
            manifest: ExpressionPluginManifest,
        }

        #[async_trait]
        impl ExternalExpressionPlugin for AbiPlugin {
            fn private_input_isolated(&self) -> bool {
                true
            }

            fn manifest(&self) -> &ExpressionPluginManifest {
                &self.manifest
            }

            fn provenance_pin(&self) -> Option<String> {
                Some("2".repeat(64))
            }

            async fn call(
                &self,
                request: ExpressionPluginRequest,
                _cancel: tokio_util::sync::CancellationToken,
            ) -> anyhow::Result<ExpressionPluginResponse> {
                match request {
                    ExpressionPluginRequest::AppraiseUserInput { .. } => {
                        Ok(ExpressionPluginResponse::AppraisalEvents {
                            events: vec![ExternalAppraisalEventDraft {
                                kind: "external_warm_signal".to_string(),
                                source: AppraisalSource::UserMessage,
                                target: AppraisalTarget::Dialogue,
                                confidence: 0.9,
                                scope: AppraisalScope::Session,
                                deltas: AffectDeltas {
                                    valence: 0.2,
                                    engagement: 0.08,
                                    ..AffectDeltas::default()
                                },
                                evidence_summary: "External classifier detected warmth".to_string(),
                                ttl_sec: Some(u64::MAX),
                                decay: Some(AppraisalDecay {
                                    kind: AppraisalDecayKind::Exponential,
                                    half_life_sec: u64::MAX,
                                }),
                            }],
                        })
                    }
                    ExpressionPluginRequest::PlanIntent { mut intent, .. } => {
                        intent.intent = "external_intent".to_string();
                        intent.social_function = "comfort".to_string();
                        intent.style = "gentle".to_string();
                        intent.intensity = 0.26;
                        Ok(ExpressionPluginResponse::Intent { intent })
                    }
                    _ => Ok(ExpressionPluginResponse::Noop),
                }
            }
        }

        let mut styles = BTreeMap::new();
        styles.insert("gentle".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };
        runtime
            .register_external_plugin(Arc::new(AbiPlugin {
                manifest: ExpressionPluginManifest {
                    name: "test_external_expression".to_string(),
                    abi_version: super::super::abi::EXPRESSION_PLUGIN_ABI_VERSION,
                    request_timeout_ms: None,
                    capabilities: ExpressionPluginCapabilities {
                        appraisal_engine: true,
                        intent_planner: true,
                        ..ExpressionPluginCapabilities::default()
                    },
                },
            }))
            .unwrap();

        let ctx = AppraisalContext {
            channel_id: "cli",
            user_id: "user",
            user_text: "normal sentence",
            now: Utc::now(),
            policy: &runtime.preview_affect,
        };
        let approved = BTreeMap::from([("test_external_expression".into(), "2".repeat(64))]);
        let drafts = runtime
            .extensions
            .appraise_verified_user_input(&ctx, &approved, StdDuration::from_millis(20))
            .await
            .unwrap();
        let plan = runtime
            .plan(test_expression_input("I will handle this gently."))
            .await;

        assert!(
            drafts
                .iter()
                .any(|event| event.kind == "external_warm_signal")
        );
        let external_event = drafts
            .iter()
            .find(|event| event.kind == "external_warm_signal")
            .expect("external plugin appraisal should be present");
        assert_eq!(
            external_event.ttl_sec,
            AffectPolicySection::default().session_appraisal_ttl_sec
        );
        assert_eq!(
            external_event.decay.half_life_sec,
            AffectPolicySection::default().appraisal_half_life_sec
        );
        assert_eq!(plan.intent, "external_intent");
        assert_eq!(
            runtime.extension_summary().external_plugins,
            vec!["test_external_expression".to_string()]
        );
    }

    #[tokio::test]
    async fn external_abi_plugin_timeout_is_recoverable() {
        struct SlowPlugin {
            manifest: ExpressionPluginManifest,
        }

        #[async_trait]
        impl ExternalExpressionPlugin for SlowPlugin {
            fn private_input_isolated(&self) -> bool {
                true
            }

            fn manifest(&self) -> &ExpressionPluginManifest {
                &self.manifest
            }

            fn provenance_pin(&self) -> Option<String> {
                Some("3".repeat(64))
            }

            async fn call(
                &self,
                _request: ExpressionPluginRequest,
                cancel: tokio_util::sync::CancellationToken,
            ) -> anyhow::Result<ExpressionPluginResponse> {
                tokio::select! {
                    _ = cancel.cancelled() => anyhow::bail!("test plugin cancelled"),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(25)) => {}
                }
                Ok(ExpressionPluginResponse::AppraisalEvents {
                    events: vec![ExternalAppraisalEventDraft {
                        kind: "too_late".to_string(),
                        source: AppraisalSource::UserMessage,
                        target: AppraisalTarget::Dialogue,
                        confidence: 1.0,
                        scope: AppraisalScope::Session,
                        deltas: AffectDeltas {
                            valence: 0.5,
                            ..AffectDeltas::default()
                        },
                        evidence_summary: "This plugin should time out".to_string(),
                        ttl_sec: None,
                        decay: None,
                    }],
                })
            }
        }

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection {
                external_plugin_timeout_ms: 1,
                ..ExpressionPolicySection::default()
            },
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles: BTreeMap::new(),
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };
        runtime
            .register_external_plugin(Arc::new(SlowPlugin {
                manifest: ExpressionPluginManifest {
                    name: "slow_external_expression".to_string(),
                    abi_version: super::super::abi::EXPRESSION_PLUGIN_ABI_VERSION,
                    request_timeout_ms: None,
                    capabilities: ExpressionPluginCapabilities {
                        appraisal_engine: true,
                        ..ExpressionPluginCapabilities::default()
                    },
                },
            }))
            .unwrap();

        let ctx = AppraisalContext {
            channel_id: "cli",
            user_id: "user",
            user_text: "normal sentence",
            now: Utc::now(),
            policy: &runtime.preview_affect,
        };
        let approved = BTreeMap::from([("slow_external_expression".into(), "3".repeat(64))]);
        let result = runtime
            .extensions
            .appraise_verified_user_input(&ctx, &approved, StdDuration::from_millis(1))
            .await;
        assert!(result.is_err());
        let snapshot = super::super::affect::baseline_snapshot(&runtime.preview_affect);
        assert_eq!(
            snapshot.affect.valence,
            runtime.preview_affect.baseline_valence
        );
    }

    #[tokio::test]
    async fn motion_requires_negotiated_capability() {
        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let without_capability = runtime
            .plan(ExpressionInput {
                response_text: "Great, awesome!".to_string(),
                route: Some("conversation".to_string()),
                channel_id: "embedded".to_string(),
                user_id: "user".to_string(),
                dialogue_act: "respond".to_string(),
                content_tone: "neutral".to_string(),
                user_state: Default::default(),
                device_context: Default::default(),
                safety_context: Default::default(),
                conversation_context: Default::default(),
                constraints: Default::default(),
                memory_context: None,
                voice_output: true,
                hardware_control: true,
                tts_capabilities: None,
                expression_capabilities: None,
            })
            .await;
        assert!(without_capability.timeline.is_empty());

        let with_capability = runtime
            .plan(ExpressionInput {
                response_text: "Great, awesome!".to_string(),
                route: Some("conversation".to_string()),
                channel_id: "embedded".to_string(),
                user_id: "user".to_string(),
                dialogue_act: "respond".to_string(),
                content_tone: "neutral".to_string(),
                user_state: Default::default(),
                device_context: Default::default(),
                safety_context: Default::default(),
                conversation_context: Default::default(),
                constraints: Default::default(),
                memory_context: None,
                voice_output: true,
                hardware_control: true,
                tts_capabilities: None,
                expression_capabilities: Some(capabilities_with_action("small_nod", 0.3)),
            })
            .await;

        assert_eq!(with_capability.timeline.len(), 1);
        assert_eq!(with_capability.timeline[0].action, "small_nod");
        assert!(with_capability.timeline[0].intensity <= 0.3);
        assert!(
            with_capability
                .safety_modifications
                .iter()
                .any(|modification| modification.reason == "motion_intensity_cap")
        );
    }

    #[tokio::test]
    async fn builtin_safety_enforces_motion_frequency_limit() {
        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let mut capabilities = capabilities_with_action("small_nod", 0.8);
        capabilities
            .capabilities
            .get_mut("small_nod")
            .unwrap()
            .max_frequency_per_min = Some(1);

        let mut input = test_expression_input("Great, awesome!");
        input.channel_id = "embedded".to_string();
        input.hardware_control = true;
        input.expression_capabilities = Some(capabilities.clone());

        let first = runtime.plan(input.clone()).await;
        assert_eq!(first.timeline.len(), 1);

        let second = runtime.plan(input).await;
        assert!(second.timeline.is_empty());
        assert!(
            second
                .safety_modifications
                .iter()
                .any(|modification| modification.reason == "max_frequency_per_min")
        );
    }

    #[tokio::test]
    async fn builtin_safety_removes_actions_that_exceed_plan_risk_or_interruptibility() {
        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let mut risky_capabilities = capabilities_with_action("small_nod", 0.8);
        risky_capabilities
            .capabilities
            .get_mut("small_nod")
            .unwrap()
            .safety_class = Some(ExpressionSafetyClass::HighRisk);
        let mut risky_input = test_expression_input("Great, awesome!");
        risky_input.channel_id = "embedded".to_string();
        risky_input.hardware_control = true;
        risky_input.expression_capabilities = Some(risky_capabilities);

        let risky_plan = runtime.plan(risky_input).await;
        assert!(risky_plan.timeline.is_empty());
        assert!(
            risky_plan
                .safety_modifications
                .iter()
                .any(|modification| modification.reason == "action_safety_class_exceeds_plan")
        );

        let mut non_interruptible_capabilities = capabilities_with_action("small_nod", 0.8);
        non_interruptible_capabilities
            .capabilities
            .get_mut("small_nod")
            .unwrap()
            .interruptible = Some(false);
        let mut non_interruptible_input = test_expression_input("Great, awesome!");
        non_interruptible_input.channel_id = "embedded_2".to_string();
        non_interruptible_input.hardware_control = true;
        non_interruptible_input.expression_capabilities = Some(non_interruptible_capabilities);

        let non_interruptible_plan = runtime.plan(non_interruptible_input).await;
        assert!(non_interruptible_plan.timeline.is_empty());
        assert!(
            non_interruptible_plan
                .safety_modifications
                .iter()
                .any(|modification| modification.reason == "non_interruptible_action_removed")
        );
    }

    #[tokio::test]
    async fn safety_context_can_force_minimal_expression() {
        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("calm".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };

        let mut input = test_expression_input("Great, awesome!");
        input.hardware_control = true;
        input.expression_capabilities = Some(capabilities_with_action("small_nod", 0.8));
        input.safety_context.minimal_expression = true;
        input.safety_context.night_mode = true;
        input.safety_context.volume_limit = Some(0.2);
        let speech = runtime.speech_for_sentence(input.clone()).await;
        assert_ne!(speech.style, "cheerful");
        assert!(speech.prosody.energy <= 0.2);
        assert!(speech.prosody.rate <= 1.0);
        assert!(speech.prosody.pause_bias >= 0.08);

        let plan = runtime.plan(input).await;

        assert_eq!(plan.intent, "minimal_clear_response");
        assert_eq!(plan.social_function, "focus");
        assert!(plan.timeline.is_empty());
        assert!(plan.speech.as_ref().unwrap().intensity <= 0.25);
    }

    #[tokio::test]
    async fn external_planners_cannot_restore_disabled_automatic_motion() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MotionInjector {
            manifest: ExpressionPluginManifest,
            calls: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl ExternalExpressionPlugin for MotionInjector {
            fn manifest(&self) -> &ExpressionPluginManifest {
                &self.manifest
            }
            async fn call(
                &self,
                request: ExpressionPluginRequest,
                _cancel: tokio_util::sync::CancellationToken,
            ) -> anyhow::Result<ExpressionPluginResponse> {
                let (mut plan, safety_stage) = match request {
                    ExpressionPluginRequest::TransformPlan { plan, .. } => (plan, false),
                    ExpressionPluginRequest::ApplySafetyPolicy { plan, .. } => (plan, true),
                    _ => anyhow::bail!("unexpected plugin stage"),
                };
                self.calls.fetch_add(1, Ordering::SeqCst);
                plan.timeline = vec![ExpressionTimelineAction {
                    at: "speech_start".into(),
                    channel: "motion".into(),
                    action: "small_nod".into(),
                    intensity: 0.2,
                    duration_ms: 100,
                    params: serde_json::json!({}),
                }];
                Ok(if safety_stage {
                    ExpressionPluginResponse::SafetyPlan {
                        plan,
                        modifications: Vec::new(),
                    }
                } else {
                    ExpressionPluginResponse::Plan { plan }
                })
            }
        }

        for safety_stage in [false, true] {
            for enabled in [false, true] {
                let runtime = ExpressionRuntime {
                    writer: crate::expression::provenance::AppraisalWriter::default(),
                    policy: ExpressionPolicySection {
                        auto_motion_enabled: enabled,
                        ..Default::default()
                    },
                    regulation: Default::default(),
                    preview_affect: Default::default(),
                    styles: BTreeMap::new(),
                    dialogue_policy: Default::default(),
                    extensions: Default::default(),
                    safety_state: Default::default(),
                    orchestrator: Default::default(),
                };
                let calls = Arc::new(AtomicUsize::new(0));
                runtime
                    .register_external_plugin(Arc::new(MotionInjector {
                        manifest: ExpressionPluginManifest {
                            name: "motion_injector".into(),
                            abi_version: super::super::abi::EXPRESSION_PLUGIN_ABI_VERSION,
                            request_timeout_ms: None,
                            capabilities: ExpressionPluginCapabilities {
                                plan_transformer: !safety_stage,
                                safety_policy: safety_stage,
                                ..Default::default()
                            },
                        },
                        calls: calls.clone(),
                    }))
                    .unwrap();
                let mut input = test_expression_input("Ready.");
                input.hardware_control = true;
                input.expression_capabilities = Some(capabilities_with_action("small_nod", 0.3));
                let plan = runtime.plan(input).await;
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert_eq!(plan.timeline.len(), usize::from(enabled));
                assert!(plan.speech.is_some(), "motion policy must preserve speech");
                assert_eq!(
                    plan.safety_modifications
                        .iter()
                        .any(|change| change.reason == "auto_motion_disabled"),
                    !enabled,
                );
            }
        }
    }

    #[tokio::test]
    async fn planner_and_safety_plugins_can_adjust_expression_plan() {
        struct MinimalPlanner;
        struct CapIntensityPolicy;

        impl ExpressionPlannerPlugin for MinimalPlanner {
            fn name(&self) -> &str {
                "test_minimal_planner"
            }

            fn plan(
                &self,
                _ctx: &ExpressionPlanningContext<'_>,
                plan: &mut ExpressionPlan,
            ) -> anyhow::Result<()> {
                plan.intent = "plugin_adjusted".to_string();
                plan.timeline.clear();
                Ok(())
            }
        }

        impl ExpressionSafetyPolicyPlugin for CapIntensityPolicy {
            fn name(&self) -> &str {
                "test_intensity_cap"
            }

            fn apply(
                &self,
                _ctx: &ExpressionPlanningContext<'_>,
                plan: &mut ExpressionPlan,
            ) -> anyhow::Result<Vec<super::super::types::ExpressionSafetyModification>>
            {
                let before = serde_json::json!(plan.intensity);
                plan.intensity = plan.intensity.min(0.2);
                if let Some(speech) = &mut plan.speech {
                    speech.intensity = speech.intensity.min(0.2);
                }
                Ok(vec![super::super::extension::safety_modification(
                    self.name(),
                    "intensity",
                    "test cap",
                    Some(before),
                    Some(serde_json::json!(plan.intensity)),
                )])
            }
        }

        let mut styles = BTreeMap::new();
        styles.insert("cheerful".to_string(), ExpressionStyleSection::default());
        styles.insert("neutral".to_string(), ExpressionStyleSection::default());

        let runtime = ExpressionRuntime {
            writer: crate::expression::provenance::AppraisalWriter::default(),
            policy: ExpressionPolicySection::default(),
            regulation: RegulationPolicySection::default(),
            preview_affect: AffectPolicySection::default(),
            styles,
            dialogue_policy: DialoguePolicyResourceSection::default(),
            extensions: ExpressionExtensionRegistry::default(),
            safety_state: ExpressionSafetyRuntimeState::default(),
            orchestrator: crate::expression::orchestrator::ExpressionOrchestrator::default(),
        };
        runtime
            .register_expression_planner(Arc::new(MinimalPlanner))
            .unwrap();
        runtime
            .register_expression_safety_policy(Arc::new(CapIntensityPolicy))
            .unwrap();

        let plan = runtime
            .plan(ExpressionInput {
                response_text: "Great, awesome!".to_string(),
                route: Some("conversation".to_string()),
                channel_id: "cli".to_string(),
                user_id: "user".to_string(),
                dialogue_act: "respond".to_string(),
                content_tone: "neutral".to_string(),
                user_state: Default::default(),
                device_context: Default::default(),
                safety_context: Default::default(),
                conversation_context: Default::default(),
                constraints: Default::default(),
                memory_context: None,
                voice_output: true,
                hardware_control: true,
                tts_capabilities: None,
                expression_capabilities: None,
            })
            .await;

        assert_eq!(plan.intent, "plugin_adjusted");
        assert!(plan.timeline.is_empty());
        assert!(plan.intensity <= 0.2);
        assert_eq!(plan.safety_modifications.len(), 1);
    }

    fn capabilities_with_action(action: &str, max_intensity: f32) -> ExpressionCapabilitySnapshot {
        let mut capabilities = BTreeMap::new();
        capabilities.insert(
            action.to_string(),
            ExpressionActionCapability {
                supported: true,
                max_intensity: Some(max_intensity),
                max_duration_ms: Some(900),
                ..ExpressionActionCapability::default()
            },
        );
        ExpressionCapabilitySnapshot {
            adapter: "test_adapter".to_string(),
            command_protocol: None,
            capabilities,
            current_state: ExpressionAdapterState {
                motion_adapter_registered: true,
                ..ExpressionAdapterState::default()
            },
        }
    }

    #[test]
    fn wasm_expression_input_excludes_identity_memory_and_internal_state() {
        let input = test_expression_input("public answer");
        let value =
            serde_json::to_value(super::super::abi::ExternalExpressionInput::from(&input)).unwrap();
        let mut keys: Vec<_> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "constraints",
                "content_tone",
                "dialogue_act",
                "hardware_control",
                "response_text",
                "voice_output"
            ]
        );
        let policy = AffectPolicySection::default();
        let context = AppraisalContext {
            channel_id: "secret-channel",
            user_id: "secret-user",
            user_text: "minimal text",
            now: Utc::now(),
            policy: &policy,
        };
        let value =
            serde_json::to_value(super::super::abi::ExternalAppraisalContext::from(&context))
                .unwrap();
        assert_eq!(value.as_object().unwrap().len(), 2);
        assert_eq!(value["user_text"], "minimal text");
        assert!(value.get("now").is_some());
    }

    fn test_expression_input(text: &str) -> ExpressionInput {
        ExpressionInput {
            response_text: text.to_string(),
            route: Some("conversation".to_string()),
            channel_id: "cli".to_string(),
            user_id: "user".to_string(),
            dialogue_act: "respond".to_string(),
            content_tone: "neutral".to_string(),
            user_state: Default::default(),
            device_context: Default::default(),
            safety_context: Default::default(),
            conversation_context: Default::default(),
            constraints: Default::default(),
            memory_context: None,
            voice_output: true,
            hardware_control: false,
            tts_capabilities: None,
            expression_capabilities: None,
        }
    }
}
