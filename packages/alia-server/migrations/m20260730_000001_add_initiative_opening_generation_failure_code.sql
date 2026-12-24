-- Privacy-safe failure diagnostics for strictly validated initiative openings.
-- The failure code records only a bounded validator category. Raw provider
-- responses, excerpts, and user text remain deliberately unpersisted.

ALTER TABLE initiative_opening_generations
    ADD COLUMN IF NOT EXISTS failure_code TEXT;

-- Rows created before typed failure diagnostics cannot be classified without
-- the deliberately discarded provider response.
UPDATE initiative_opening_generations
SET failure_code = 'legacy_unclassified'
WHERE status = 'invalid_output'
  AND failure_code IS NULL;

ALTER TABLE initiative_opening_generations
    DROP CONSTRAINT IF EXISTS initiative_opening_generations_failure_code_check;

ALTER TABLE initiative_opening_generations
    ADD CONSTRAINT initiative_opening_generations_failure_code_check CHECK (
        (status = 'invalid_output' AND failure_code IN (
            'empty_content',
            'response_too_large',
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
