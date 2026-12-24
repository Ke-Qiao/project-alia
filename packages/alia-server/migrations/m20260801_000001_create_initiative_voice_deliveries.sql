-- Durable, at-most-once Embedded voice delivery state for an already-persisted
-- automatic Web initiative delivery. The Web receipt remains canonical and is
-- never rolled back by a downstream voice outcome.

CREATE UNIQUE INDEX IF NOT EXISTS idx_initiative_deliveries_voice_identity
    ON initiative_deliveries (
        delivery_id,
        user_id,
        source_event_seq,
        generation_id,
        decision_id,
        episode_id
    );

CREATE TABLE IF NOT EXISTS initiative_voice_deliveries (
    voice_delivery_id UUID PRIMARY KEY,
    delivery_id UUID NOT NULL UNIQUE,
    user_id UUID NOT NULL,
    source_event_seq BIGINT NOT NULL CHECK (source_event_seq >= 1),
    generation_id UUID NOT NULL,
    decision_id TEXT NOT NULL CHECK (BTRIM(decision_id) <> ''),
    episode_id TEXT NOT NULL CHECK (BTRIM(episode_id) <> ''),
    action TEXT NOT NULL CHECK (action IN ('comfort_statement', 'gentle_question')),
    delivery_kind TEXT NOT NULL CHECK (delivery_kind = 'affective_automatic'),
    observation_provenance TEXT NOT NULL CHECK (observation_provenance = 'operator_simulation'),
    channel TEXT NOT NULL CHECK (channel = 'embedded'),
    target_channel_id TEXT CHECK (
        target_channel_id IS NULL OR BTRIM(target_channel_id) <> ''
    ),
    status TEXT NOT NULL CHECK (status IN (
        'pending', 'in_progress', 'completed', 'skipped', 'failed', 'interrupted'
    )),
    reason_code TEXT CHECK (
        reason_code IS NULL OR (
            BTRIM(reason_code) <> '' AND LENGTH(reason_code) <= 100
        )
    ),
    content_fingerprint TEXT NOT NULL CHECK (LENGTH(content_fingerprint) = 64),
    accepted_at TIMESTAMPTZ NOT NULL,
    attempted_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (user_id, source_event_seq),
    UNIQUE (user_id, decision_id),
    UNIQUE (user_id, episode_id),
    FOREIGN KEY (
        delivery_id,
        user_id,
        source_event_seq,
        generation_id,
        decision_id,
        episode_id
    ) REFERENCES initiative_deliveries (
        delivery_id,
        user_id,
        source_event_seq,
        generation_id,
        decision_id,
        episode_id
    ) ON DELETE CASCADE,
    FOREIGN KEY (generation_id, user_id, source_event_seq, decision_id)
        REFERENCES initiative_opening_generations(
            generation_id, user_id, source_event_seq, decision_id
        ),
    CHECK (attempted_at IS NULL OR attempted_at >= accepted_at),
    CHECK (completed_at IS NULL OR (
        attempted_at IS NOT NULL AND completed_at >= attempted_at
    )),
    CHECK (
        (status = 'pending'
            AND target_channel_id IS NULL
            AND reason_code IS NULL
            AND attempted_at IS NULL
            AND completed_at IS NULL)
        OR (status = 'in_progress'
            AND reason_code IS NULL
            AND attempted_at IS NOT NULL
            AND completed_at IS NULL)
        OR (status = 'completed'
            AND target_channel_id IS NOT NULL
            AND reason_code IS NULL
            AND attempted_at IS NOT NULL
            AND completed_at IS NOT NULL)
        OR (status IN ('skipped', 'failed', 'interrupted')
            AND reason_code IS NOT NULL
            AND attempted_at IS NOT NULL
            AND completed_at IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_initiative_voice_deliveries_recovery
    ON initiative_voice_deliveries(status, accepted_at, user_id);

CREATE INDEX IF NOT EXISTS idx_initiative_voice_deliveries_user_completed
    ON initiative_voice_deliveries(user_id, completed_at DESC, source_event_seq DESC);
