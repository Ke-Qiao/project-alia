use utoipa::OpenApi;

use crate::api;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Alia Server API",
        version = "0.1.0",
        description = "Project Alia central backend API"
    ),
    paths(
        // Health
        api::health::health_check,
        // Auth
        api::auth::login,
        api::auth::register,
        api::auth::refresh,
        // Affective personality lab
        api::affective_lab::simulate,
        api::affective_lab::start_chat,
        // Persisted cognition shadow and pure replay
        api::cognition::get_state,
        api::cognition::list_events,
        api::cognition::list_thoughts,
        api::cognition::submit_observation,
        api::cognition::submit_context_observation,
        api::cognition::submit_opportunity,
        api::cognition::simulate,
        // Shadow initiative review and exact-target feedback
        api::initiative::list_decisions,
        api::initiative::get_decision,
        api::initiative::submit_feedback,
        // Users
        api::users::get_me,
        api::users::list_users,
        api::users::get_user,
        api::users::update_user,
        api::users::delete_user,
        // Sensors
        api::sensors::list_sensors,
        api::sensors::get_sensor,
        api::sensors::register_sensor,
        api::sensors::unregister_sensor,
        api::sensors::ingest_reading,
        api::sensors::ingest_batch,
        api::sensors::get_latest,
        api::sensors::query_readings,
        // Skills
        api::skills::list_skills,
        api::skills::get_skill,
        api::skills::create_skill,
        api::skills::update_skill,
        api::skills::delete_skill,
        api::skills::match_skill,
    ),
    components(schemas(
        // Health
        api::health::HealthResponse,
        api::health::ModuleStatus,
        // Auth
        api::auth::LoginRequest,
        api::auth::RegisterRequest,
        api::auth::RefreshRequest,
        api::auth::AuthResponse,
        api::auth::UserInfo,
        api::auth::TokenResponse,
        // Affective personality lab
        api::affective_lab::AffectiveSignalKind,
        api::affective_lab::AffectiveLabelInput,
        api::affective_lab::EvidenceModalityInput,
        api::affective_lab::AffectiveLabOriginInput,
        api::affective_lab::AffectiveLabChannelInput,
        api::affective_lab::RecentTurnActorInput,
        api::affective_lab::RecentTurnOriginInput,
        api::affective_lab::UserUtteranceInput,
        api::affective_lab::ObservationFeatureValueInput,
        api::affective_lab::ObservationFeatureInput,
        api::affective_lab::VadSegmentInput,
        api::affective_lab::AcousticEventInput,
        api::affective_lab::ProsodyEvidenceInput,
        api::affective_lab::TranscriptEvidenceInput,
        api::affective_lab::ObservationEvidenceInput,
        api::affective_lab::ObservationBundleInput,
        api::affective_lab::AffectiveSignalInput,
        api::affective_lab::InitiativeContextInput,
        api::affective_lab::AffectiveFeedbackKind,
        api::affective_lab::AffectiveFeedbackTargetInput,
        api::affective_lab::AffectiveFeedbackInput,
        api::affective_lab::AffectiveLabTurnRole,
        api::affective_lab::AffectiveLabRecentTurnInput,
        api::affective_lab::AffectiveLabRequest,
        api::affective_lab::AffectiveLabMode,
        api::affective_lab::AffectiveLabDelivery,
        api::affective_lab::AffectiveLabInferenceStatus,
        api::affective_lab::AffectiveLabSemanticClaimTrace,
        api::affective_lab::AffectiveLabSemanticInferenceTrace,
        api::affective_lab::AffectiveOpeningMessage,
        api::affective_lab::EvidenceTraceStatus,
        api::affective_lab::EvidenceSourceStatusTrace,
        api::affective_lab::EvidenceObservationTrace,
        api::affective_lab::EvidenceHypothesisTrace,
        api::affective_lab::EvidenceCorrelationTrace,
        api::affective_lab::EvidenceContributionTrace,
        api::affective_lab::EvidenceFusionTrace,
        api::affective_lab::AffectiveEvidenceTrace,
        api::affective_lab::AffectiveLabResponse,
        // Persisted cognition shadow and pure replay
        api::cognition::CognitionStateResponse,
        api::cognition::CognitionStateResponseState,
        api::cognition::CognitionEventResponse,
        api::cognition::CognitionSemanticInferenceResponse,
        api::cognition::CognitionSemanticClaimResponse,
        api::cognition::CognitionEventPage,
        api::cognition::CognitionThoughtResponse,
        api::cognition::CognitionThoughtPage,
        api::cognition::CognitionObservationRequest,
        api::cognition::CognitionContextObservationKind,
        api::cognition::CognitionContextualActivity,
        api::cognition::CognitionObservationAddressee,
        api::cognition::CognitionContextObservationInput,
        api::cognition::CognitionContextObservationRequest,
        api::cognition::CognitionOpportunityKind,
        api::cognition::CognitionOpportunityInput,
        api::cognition::CognitionOpportunityRequest,
        api::cognition::CognitionObservationDecisionResponse,
        api::cognition::CognitionOpeningGenerationResponse,
        api::cognition::CognitionRepetitionBasisResponse,
        api::cognition::CognitionObservationDeliveryResponse,
        api::cognition::CognitionVoiceDeliveryResponse,
        api::cognition::CognitionObservationResponse,
        api::cognition::CognitionSimulationActor,
        api::cognition::CognitionSimulationOrigin,
        api::cognition::CognitionSimulationContextInput,
        api::cognition::CognitionSimulationEventInput,
        api::cognition::CognitionSimulationRequest,
        api::cognition::CognitionSimulationStepResponse,
        api::cognition::CognitionSimulationStateResponse,
        api::cognition::CognitionSimulationResponse,
        // Shadow initiative review and feedback
        api::initiative::InitiativeDecisionSummaryResponse,
        api::initiative::InitiativeDecisionPage,
        api::initiative::InitiativeDecisionDetailResponse,
        api::initiative::InitiativeFeedbackKind,
        api::initiative::InitiativeFeedbackTargetRequest,
        api::initiative::InitiativeFeedbackRequest,
        api::initiative::InitiativeFeedbackResponse,
        api::users::UserResponse,
        api::users::UpdateUserRequest,
        // Sensors
        crate::providers::sensor::SensorDefinition,
        crate::providers::sensor::SensorReading,
        crate::providers::sensor::SensorSummary,
        crate::providers::sensor::SensorQuery,
        api::sensors::RegisterSensorRequest,
        api::sensors::IngestRequest,
        // Skills
        api::skills::SkillResponse,
        api::skills::CatalogStatus,
        api::skills::SkillMutationResponse,
        api::skills::DeleteSkillResponse,
        api::skills::MatchSkillResponse,
        api::skills::CreateSkillRequest,
        api::skills::UpdateSkillRequest,
        api::skills::MatchRequest,
    )),
    tags(
        (name = "health", description = "Health check"),
        (name = "auth", description = "Authentication"),
        (name = "affective-lab", description = "Deterministic affective personality review and formal Web chat entry"),
        (name = "cognition", description = "Authenticated persisted cognition inspection, observation-driven affective execution, and side-effect-free replay"),
        (name = "initiative", description = "Authenticated initiative decisions, durable Web delivery receipts, and exact-target feedback"),
        (name = "users", description = "User management"),
        (name = "device", description = "Device management"),
        (name = "voice", description = "Voice interaction"),
        (name = "conversations", description = "Conversation history"),
        (name = "plugins", description = "Plugin management"),
        (name = "rules", description = "Automation rules"),
        (name = "settings", description = "User settings"),
        (name = "sensors", description = "Sensor data"),
        (name = "memories", description = "Memory management"),
        (name = "personas", description = "Persona management"),
        (name = "insights", description = "Background insights system"),
        (name = "skills", description = "Skill definitions — extend what the LLM knows how to do well"),
        (name = "scheduler", description = "Task scheduler"),
        (name = "tools", description = "Tool invocations — extend what the LLM can do"),
    ),
    modifiers(&SecurityAddon)
)]
pub struct ApiDoc;

struct SecurityAddon;

impl utoipa::Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            utoipa::openapi::security::SecurityScheme::Http(
                utoipa::openapi::security::HttpBuilder::new()
                    .scheme(utoipa::openapi::security::HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .build(),
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_mutation_and_match_contracts_are_registered() {
        let document = serde_json::to_value(ApiDoc::openapi()).expect("OpenAPI should serialize");

        for pointer in [
            "/paths/~1api~1v1~1skills/post",
            "/paths/~1api~1v1~1skills~1{name}/put",
            "/paths/~1api~1v1~1skills~1{name}/delete",
            "/paths/~1api~1v1~1skills~1match/post",
            "/paths/~1api~1v1~1skills/post/responses/202",
            "/paths/~1api~1v1~1skills~1{name}/put/responses/202",
            "/paths/~1api~1v1~1skills~1{name}/delete/responses/202",
            "/paths/~1api~1v1~1skills/post/responses/403",
            "/paths/~1api~1v1~1skills~1{name}/put/responses/403",
            "/paths/~1api~1v1~1skills~1{name}/delete/responses/403",
            "/components/schemas/SkillMutationResponse",
            "/components/schemas/DeleteSkillResponse",
            "/components/schemas/MatchSkillResponse",
        ] {
            assert!(
                document.pointer(pointer).is_some(),
                "OpenAPI contract is missing {pointer}"
            );
        }
    }

    #[test]
    fn registration_closed_contract_is_registered() {
        let document = serde_json::to_value(ApiDoc::openapi()).expect("OpenAPI should serialize");

        assert!(
            document
                .pointer("/paths/~1api~1v1~1auth~1register/post/responses/409")
                .is_some(),
            "OpenAPI contract is missing the closed-registration response"
        );
    }

    #[test]
    fn affective_lab_contracts_are_registered() {
        let document = serde_json::to_value(ApiDoc::openapi()).expect("OpenAPI should serialize");

        for pointer in [
            "/paths/~1api~1v1~1affective-lab~1simulate/post",
            "/paths/~1api~1v1~1affective-lab~1start-chat/post",
            "/paths/~1api~1v1~1affective-lab~1simulate/post/requestBody/content/application~1json/examples/multisource_observation/value",
            "/paths/~1api~1v1~1affective-lab~1simulate/post/requestBody/content/application~1json/examples/wrong_inference/value/feedback/target/estimate_fingerprint",
            "/paths/~1api~1v1~1affective-lab~1start-chat/post/requestBody/content/application~1json/example/idempotency_key",
            "/paths/~1api~1v1~1affective-lab~1simulate/post/responses/401",
            "/paths/~1api~1v1~1affective-lab~1simulate/post/responses/422",
            "/paths/~1api~1v1~1affective-lab~1start-chat/post/responses/500",
            "/components/schemas/AffectiveLabRequest",
            "/components/schemas/AffectiveLabResponse",
            "/components/schemas/AffectiveLabSemanticInferenceTrace",
            "/components/schemas/AffectiveFeedbackTargetInput",
            "/components/schemas/InitiativeContextInput",
            "/components/schemas/UserUtteranceInput",
            "/components/schemas/ObservationBundleInput",
            "/components/schemas/ObservationEvidenceInput",
            "/components/schemas/AffectiveEvidenceTrace",
        ] {
            assert!(
                document.pointer(pointer).is_some(),
                "OpenAPI contract is missing {pointer}"
            );
        }

        for pointer in [
            "/components/schemas/AffectiveSignalInput/properties/user_utterance",
            "/components/schemas/AffectiveSignalInput/properties/observation_bundle",
            "/components/schemas/AffectiveLabResponse/properties/evidence_trace",
            "/components/schemas/AffectiveLabResponse/properties/semantic_inference",
            "/components/schemas/AffectiveFeedbackInput/properties/target",
            "/components/schemas/AffectiveFeedbackTargetInput/properties/estimate_fingerprint",
            "/components/schemas/EvidenceContributionTrace/properties/recency_decay",
            "/components/schemas/EvidenceFusionTrace/properties/correlation_groups",
        ] {
            assert!(
                document.pointer(pointer).is_some(),
                "OpenAPI additive affective contract is missing {pointer}"
            );
        }

        let evidence_schema = document
            .pointer("/components/schemas/ObservationEvidenceInput")
            .expect("observation evidence schema");
        let evidence_schema =
            serde_json::to_string(evidence_schema).expect("evidence schema serializes");
        for discriminator in [
            "recent_user_turn",
            "behavioral_observation",
            "sensor_observation",
            "audio_observation",
            "provider_affect_assertion",
            "correlation_group",
            "derived_from",
        ] {
            assert!(
                evidence_schema.contains(discriminator),
                "OpenAPI evidence union is missing {discriminator}"
            );
        }
    }

    #[test]
    fn cognition_shadow_contracts_are_registered_and_redacted() {
        let document = serde_json::to_value(ApiDoc::openapi()).expect("OpenAPI should serialize");

        for pointer in [
            "/paths/~1api~1v1~1cognition~1state/get",
            "/paths/~1api~1v1~1cognition~1events/get",
            "/paths/~1api~1v1~1cognition~1thoughts/get",
            "/paths/~1api~1v1~1cognition~1observations/post",
            "/paths/~1api~1v1~1cognition~1context-observations/post",
            "/paths/~1api~1v1~1cognition~1opportunities/post",
            "/paths/~1api~1v1~1cognition~1simulate/post",
            "/paths/~1api~1v1~1initiative~1decisions/get",
            "/paths/~1api~1v1~1initiative~1decisions~1{id}/get",
            "/paths/~1api~1v1~1initiative~1feedback/post",
            "/paths/~1api~1v1~1cognition~1events/get/responses/400",
            "/paths/~1api~1v1~1cognition~1observations/post/responses/409",
            "/paths/~1api~1v1~1initiative~1decisions~1{id}/get/responses/404",
            "/components/schemas/CognitionStateResponse/properties/runtime_mode",
            "/components/schemas/CognitionStateResponse/properties/automatic_delivery_enabled",
            "/components/schemas/CognitionStateResponse/properties/delivery_status",
            "/components/schemas/CognitionEventPage/properties/next_cursor",
            "/components/schemas/CognitionThoughtResponse/properties/source_event_ids",
            "/components/schemas/CognitionThoughtResponse/properties/source_estimate_ids",
            "/components/schemas/CognitionThoughtResponse/properties/source_memory_ids",
            "/components/schemas/CognitionThoughtResponse/properties/initiative_kind",
            "/components/schemas/CognitionContextObservationRequest",
            "/components/schemas/CognitionOpportunityRequest",
            "/components/schemas/CognitionEventResponse/properties/semantic_inference",
            "/components/schemas/CognitionSemanticInferenceResponse/properties/status",
            "/components/schemas/CognitionSemanticInferenceResponse/properties/claims",
            "/components/schemas/CognitionSemanticClaimResponse/properties/final_confidence",
            "/components/schemas/CognitionThoughtResponse/properties/related_goal_ids",
            "/components/schemas/CognitionThoughtResponse/properties/emotion",
            "/components/schemas/CognitionThoughtResponse/properties/expressed_at",
            "/components/schemas/CognitionObservationRequest/properties/text",
            "/components/schemas/CognitionObservationRequest/properties/idempotency_key",
            "/components/schemas/CognitionObservationResponse/properties/observation_provenance",
            "/components/schemas/CognitionObservationResponse/properties/delivery_trigger",
            "/components/schemas/CognitionObservationResponse/properties/generation",
            "/components/schemas/CognitionObservationResponse/properties/delivery",
            "/components/schemas/CognitionObservationDecisionResponse/properties/recent_affective_care",
            "/components/schemas/CognitionObservationDecisionResponse/properties/repetition",
            "/components/schemas/CognitionObservationDecisionResponse/properties/repetition_basis",
            "/components/schemas/CognitionRepetitionBasisResponse/properties/prior_source_event_received_at",
            "/components/schemas/CognitionRepetitionBasisResponse/properties/current_event_received_at",
            "/components/schemas/CognitionObservationDeliveryResponse/properties/conversation_id",
            "/components/schemas/CognitionObservationDeliveryResponse/properties/status",
            "/components/schemas/CognitionSimulationRequest/properties/events",
            "/components/schemas/CognitionSimulationResponse/properties/steps",
            "/components/schemas/InitiativeDecisionSummaryResponse/properties/delivery_status",
            "/components/schemas/InitiativeDecisionSummaryResponse/properties/source_event_sequence",
            "/components/schemas/InitiativeDecisionDetailResponse/properties/source_event_sequence",
            "/components/schemas/InitiativeDecisionDetailResponse/properties/would_expression",
            "/components/schemas/InitiativeDecisionDetailResponse/properties/evaluator_version",
            "/components/schemas/InitiativeFeedbackRequest/properties/target",
        ] {
            assert!(
                document.pointer(pointer).is_some(),
                "OpenAPI cognition shadow contract is missing {pointer}"
            );
        }
        assert_eq!(
            document
                .pointer(
                    "/components/schemas/CognitionSemanticInferenceResponse/properties/claims/items/$ref",
                )
                .and_then(serde_json::Value::as_str),
            Some("#/components/schemas/CognitionSemanticClaimResponse")
        );

        let event_properties = document
            .pointer("/components/schemas/CognitionEventResponse/properties")
            .and_then(serde_json::Value::as_object)
            .expect("cognition event properties");
        assert!(
            !event_properties.contains_key("payload"),
            "redacted event response must not expose payload"
        );
        assert!(
            !event_properties.contains_key("text"),
            "redacted event response must not expose raw text"
        );

        let simulation_event_properties = document
            .pointer("/components/schemas/CognitionSimulationEventInput/properties")
            .and_then(serde_json::Value::as_object)
            .expect("simulation event properties");
        assert!(
            !simulation_event_properties.contains_key("user_id"),
            "simulation user identity must come from authentication"
        );

        let observation_properties = document
            .pointer("/components/schemas/CognitionObservationRequest/properties")
            .and_then(serde_json::Value::as_object)
            .expect("observation request properties");
        for forbidden in [
            "user_id",
            "actor",
            "origin",
            "source_id",
            "channel",
            "confidence",
            "occurred_at",
        ] {
            assert!(
                !observation_properties.contains_key(forbidden),
                "observation request must not let callers spoof {forbidden}"
            );
        }

        let feedback_properties = document
            .pointer("/components/schemas/InitiativeFeedbackRequest/properties")
            .and_then(serde_json::Value::as_object)
            .expect("initiative feedback properties");
        assert!(
            !feedback_properties.contains_key("user_id"),
            "feedback user identity must come from authentication"
        );
    }
}
