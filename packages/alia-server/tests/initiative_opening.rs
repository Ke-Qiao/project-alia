#[test]
fn initiative_opening_migration_is_write_once_and_links_delivery_identity() {
    let sql =
        include_str!("../migrations/m20260729_000002_create_initiative_opening_generations.sql");

    assert!(sql.contains("CREATE TABLE IF NOT EXISTS initiative_opening_generations"));
    assert!(sql.contains("'generated', 'abstained'"));
    assert!(sql.contains("normalized_generation IS NOT NULL"));
    assert!(sql.contains("normalized_generation IS NULL"));
    assert!(sql.contains("ADD COLUMN IF NOT EXISTS generation_id UUID"));
    assert!(sql.contains("idx_initiative_decisions_opening_identity"));
    assert!(sql.contains("initiative_opening_generations_decision_identity_fk"));
    assert!(sql.contains(
        "FOREIGN KEY (user_id, source_event_seq, decision_id)\n    REFERENCES initiative_decisions"
    ));
    assert!(sql.contains("initiative_decisions_generation_identity_fk"));
    assert!(sql.contains("initiative_deliveries_generation_identity_fk"));
    assert!(sql.contains("UNIQUE (user_id, source_event_seq)"));
    assert!(sql.contains("UNIQUE (user_id, decision_id)"));
    assert!(sql.contains("UNIQUE (generation_id, user_id, source_event_seq, decision_id)"));
    assert!(sql.contains("LENGTH(request_fingerprint) = 64"));
    assert!(sql.contains("'invalid_output', 'interrupted'"));
    assert!(sql.contains("request_snapshot JSONB NOT NULL"));
    assert!(sql.contains("allowed_grounding_refs JSONB NOT NULL"));
    assert!(!sql.contains("raw_response"));
    assert!(!sql.contains("scheduled_at"));
    assert!(!sql.contains("next_attempt_at"));
}

#[test]
fn initiative_opening_failure_code_migration_is_bounded_and_privacy_safe() {
    let sql = include_str!(
        "../migrations/m20260730_000001_add_initiative_opening_generation_failure_code.sql"
    );

    assert!(sql.contains("ADD COLUMN IF NOT EXISTS failure_code TEXT"));
    assert!(sql.contains("SET failure_code = 'legacy_unclassified'"));
    assert!(sql.contains("status = 'invalid_output' AND failure_code IN"));
    assert!(sql.contains("status <> 'invalid_output' AND failure_code IS NULL"));
    for code in [
        "empty_content",
        "response_too_large",
        "non_json",
        "non_object",
        "unexpected_fields",
        "invalid_field_shape",
        "schema_version_mismatch",
        "invalid_abstain_shape",
        "missing_utterance",
        "missing_dialogue_act",
        "invalid_utterance",
        "dialogue_act_mismatch",
        "question_limit_exceeded",
        "question_count_mismatch",
        "invalid_grounding_refs",
        "invalid_request",
        "request_build_failed",
        "legacy_unclassified",
    ] {
        assert!(sql.contains(&format!("'{code}'")), "missing {code}");
    }
    assert!(!sql.contains("raw_response"));
    assert!(!sql.contains("response_excerpt"));
    assert!(!sql.contains("user_text"));
}

#[test]
fn initiative_opening_truncation_migration_extends_the_bounded_failure_vocabulary() {
    let sql = include_str!(
        "../migrations/m20260731_000001_add_initiative_opening_output_truncated_failure_code.sql"
    );

    assert!(
        sql.contains("DROP CONSTRAINT IF EXISTS initiative_opening_generations_failure_code_check")
    );
    assert!(sql.contains("status = 'invalid_output' AND failure_code IN"));
    assert!(sql.contains("status <> 'invalid_output' AND failure_code IS NULL"));
    for code in [
        "empty_content",
        "response_too_large",
        "output_truncated",
        "non_json",
        "non_object",
        "unexpected_fields",
        "invalid_field_shape",
        "schema_version_mismatch",
        "invalid_abstain_shape",
        "missing_utterance",
        "missing_dialogue_act",
        "invalid_utterance",
        "dialogue_act_mismatch",
        "question_limit_exceeded",
        "question_count_mismatch",
        "invalid_grounding_refs",
        "invalid_request",
        "request_build_failed",
        "legacy_unclassified",
    ] {
        assert!(sql.contains(&format!("'{code}'")), "missing {code}");
    }
    assert!(!sql.contains("raw_response"));
    assert!(!sql.contains("response_excerpt"));
    assert!(!sql.contains("user_text"));
}
