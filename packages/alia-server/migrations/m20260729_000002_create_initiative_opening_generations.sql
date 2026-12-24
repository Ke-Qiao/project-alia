-- Provider-neutral, write-once initiative opening generation evidence.
-- Raw provider responses are deliberately not persisted. A generated or
-- abstained row keeps only the strictly validated normalized outcome.

-- PostgreSQL requires the referenced identity to be unique in the same
-- column order as the generation-to-decision foreign key below.
CREATE UNIQUE INDEX IF NOT EXISTS idx_initiative_decisions_opening_identity
    ON initiative_decisions(user_id, source_event_seq, decision_id);

CREATE TABLE IF NOT EXISTS initiative_opening_generations (
    generation_id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    source_event_seq BIGINT NOT NULL CHECK (source_event_seq >= 1),
    decision_id TEXT NOT NULL CHECK (BTRIM(decision_id) <> ''),
    status TEXT NOT NULL CHECK (status IN (
        'in_progress', 'generated', 'abstained', 'timed_out', 'unavailable',
        'invalid_output', 'interrupted'
    )),
    normalized_generation JSONB CHECK (
        normalized_generation IS NULL OR JSONB_TYPEOF(normalized_generation) = 'object'
    ),
    schema_version TEXT NOT NULL CHECK (BTRIM(schema_version) <> ''),
    prompt_version TEXT NOT NULL CHECK (BTRIM(prompt_version) <> ''),
    profile_id TEXT NOT NULL CHECK (BTRIM(profile_id) <> ''),
    provider_id TEXT,
    model_version TEXT,
    generator_version TEXT NOT NULL CHECK (BTRIM(generator_version) <> ''),
    latency_ms BIGINT CHECK (latency_ms IS NULL OR latency_ms >= 0),
    request_snapshot JSONB NOT NULL CHECK (JSONB_TYPEOF(request_snapshot) = 'object'),
    request_fingerprint TEXT NOT NULL CHECK (LENGTH(request_fingerprint) = 64),
    allowed_grounding_refs JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (
        JSONB_TYPEOF(allowed_grounding_refs) = 'array'
    ),
    started_at TIMESTAMPTZ NOT NULL,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (user_id, source_event_seq),
    UNIQUE (user_id, decision_id),
    UNIQUE (generation_id, user_id, source_event_seq, decision_id),
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE,
    CHECK (completed_at IS NULL OR completed_at >= started_at),
    CHECK (
        (status = 'in_progress'
            AND normalized_generation IS NULL
            AND latency_ms IS NULL
            AND completed_at IS NULL)
        OR (status IN ('generated', 'abstained')
            AND normalized_generation IS NOT NULL
            AND latency_ms IS NOT NULL
            AND completed_at IS NOT NULL)
        OR (status IN ('timed_out', 'unavailable', 'invalid_output', 'interrupted')
            AND normalized_generation IS NULL
            AND latency_ms IS NOT NULL
            AND completed_at IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_initiative_opening_generations_user_created
    ON initiative_opening_generations(user_id, created_at DESC, source_event_seq DESC);

CREATE INDEX IF NOT EXISTS idx_initiative_opening_generations_status_started
    ON initiative_opening_generations(status, started_at);

ALTER TABLE initiative_opening_generations
    DROP CONSTRAINT IF EXISTS initiative_opening_generations_decision_identity_fk;

ALTER TABLE initiative_opening_generations
    ADD CONSTRAINT initiative_opening_generations_decision_identity_fk
    FOREIGN KEY (user_id, source_event_seq, decision_id)
    REFERENCES initiative_decisions(user_id, source_event_seq, decision_id)
    ON DELETE CASCADE;

ALTER TABLE initiative_decisions
    ADD COLUMN IF NOT EXISTS generation_id UUID;

ALTER TABLE initiative_decisions
    DROP CONSTRAINT IF EXISTS initiative_decisions_delivery_state_check;

ALTER TABLE initiative_decisions
    ADD CONSTRAINT initiative_decisions_delivery_state_check CHECK (
        (delivery_attempted = FALSE AND delivery_status IN (
            'shadow_not_delivered', 'not_attempted'
        ))
        OR (delivery_attempted = FALSE
            AND generation_id IS NOT NULL
            AND delivery_status IN (
                'generation_abstained', 'generation_timed_out',
                'generation_unavailable', 'generation_invalid_output',
                'generation_interrupted', 'generation_integrity_failed'
            ))
        OR (delivery_attempted = TRUE AND delivery_status = 'web_chat_persisted')
    );

ALTER TABLE initiative_decisions
    DROP CONSTRAINT IF EXISTS initiative_decisions_generation_identity_fk;

ALTER TABLE initiative_decisions
    ADD CONSTRAINT initiative_decisions_generation_identity_fk
    FOREIGN KEY (generation_id, user_id, source_event_seq, decision_id)
    REFERENCES initiative_opening_generations(
        generation_id, user_id, source_event_seq, decision_id
    );

ALTER TABLE initiative_deliveries
    ADD COLUMN IF NOT EXISTS generation_id UUID;

ALTER TABLE initiative_deliveries
    DROP CONSTRAINT IF EXISTS initiative_deliveries_generation_identity_fk;

ALTER TABLE initiative_deliveries
    ADD CONSTRAINT initiative_deliveries_generation_identity_fk
    FOREIGN KEY (generation_id, user_id, source_event_seq, decision_id)
    REFERENCES initiative_opening_generations(
        generation_id, user_id, source_event_seq, decision_id
    );
