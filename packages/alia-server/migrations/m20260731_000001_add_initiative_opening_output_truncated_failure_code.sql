-- Extend the bounded initiative-opening diagnostic vocabulary for provider
-- responses that ended because the configured output budget was exhausted.
-- This remains a category only: raw provider output, excerpts, and user text
-- are deliberately not persisted.

ALTER TABLE initiative_opening_generations
    DROP CONSTRAINT IF EXISTS initiative_opening_generations_failure_code_check;

ALTER TABLE initiative_opening_generations
    ADD CONSTRAINT initiative_opening_generations_failure_code_check CHECK (
        (status = 'invalid_output' AND failure_code IN (
            'empty_content',
            'response_too_large',
            'output_truncated',
            'non_json',
            'non_object',
            'unexpected_fields',
            'invalid_field_shape',
            'schema_version_mismatch',
            'invalid_abstain_shape',
            'missing_utterance',
            'missing_dialogue_act',
            'invalid_utterance',
            'dialogue_act_mismatch',
            'question_limit_exceeded',
            'question_count_mismatch',
            'invalid_grounding_refs',
            'invalid_request',
            'request_build_failed',
            'legacy_unclassified'
        ))
        OR (status <> 'invalid_output' AND failure_code IS NULL)
    );
