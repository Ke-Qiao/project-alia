-- Write-once semantic affect evidence for durable cognitive events.
--
-- A row is reserved before the external evaluator is called and transitions exactly once from
-- in_progress to a terminal status. Terminal rows are replay inputs: the model must never be
-- called again for the same (user_id, event_seq). Raw model responses and duplicate conversation
-- text deliberately do not belong in this table.

CREATE TABLE IF NOT EXISTS cognitive_event_affect_inferences (
    user_id UUID NOT NULL,
    event_seq BIGINT NOT NULL CHECK (event_seq >= 1),
    status TEXT NOT NULL CHECK (status IN (
        'in_progress', 'inferred', 'no_evidence', 'timed_out', 'unavailable', 'invalid_output',
        'provider_error', 'invalid_context', 'interrupted'
    )),
    normalized_inference JSONB CHECK (
        normalized_inference IS NULL OR JSONB_TYPEOF(normalized_inference) = 'object'
    ),
    schema_version TEXT NOT NULL CHECK (BTRIM(schema_version) <> ''),
    prompt_version TEXT NOT NULL CHECK (BTRIM(prompt_version) <> ''),
    profile_id TEXT NOT NULL CHECK (BTRIM(profile_id) <> ''),
    provider_id TEXT,
    model_version TEXT,
    evaluator_version TEXT NOT NULL CHECK (BTRIM(evaluator_version) <> ''),
    latency_ms BIGINT CHECK (latency_ms IS NULL OR latency_ms >= 0),
    context_refs JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (JSONB_TYPEOF(context_refs) = 'array'),
    context_fingerprint TEXT NOT NULL CHECK (LENGTH(context_fingerprint) = 64),
    started_at TIMESTAMPTZ NOT NULL,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, event_seq),
    FOREIGN KEY (user_id, event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE,
    CHECK (
        (status = 'in_progress'
            AND normalized_inference IS NULL
            AND latency_ms IS NULL
            AND completed_at IS NULL)
        OR (status IN ('inferred', 'no_evidence')
            AND normalized_inference IS NOT NULL
            AND latency_ms IS NOT NULL
            AND completed_at IS NOT NULL)
        OR (status IN (
                'timed_out', 'unavailable', 'invalid_output', 'provider_error',
                'invalid_context', 'interrupted'
            )
            AND normalized_inference IS NULL
            AND latency_ms IS NOT NULL
            AND completed_at IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_cognitive_event_affect_inferences_status_started
    ON cognitive_event_affect_inferences(status, started_at);
