-- Durable, per-user cognition stream and shadow initiative audit trail.
-- Shadow records are deliberately isolated from chat, proactive delivery, and hardware tables.

CREATE TABLE IF NOT EXISTS cognitive_user_streams (
    user_id UUID PRIMARY KEY,
    next_event_seq BIGINT NOT NULL DEFAULT 1 CHECK (next_event_seq >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS cognitive_events (
    user_id UUID NOT NULL,
    event_seq BIGINT NOT NULL CHECK (event_seq >= 1),
    event_id TEXT NOT NULL CHECK (BTRIM(event_id) <> ''),
    idempotency_key TEXT NOT NULL CHECK (BTRIM(idempotency_key) <> ''),
    request_fingerprint TEXT NOT NULL CHECK (LENGTH(request_fingerprint) = 64),
    session_id UUID,
    turn_id UUID,
    channel_id TEXT,
    kind TEXT NOT NULL CHECK (BTRIM(kind) <> ''),
    actor TEXT NOT NULL CHECK (actor IN ('user', 'alia', 'environment', 'operator')),
    origin TEXT NOT NULL CHECK (origin IN (
        'user_input', 'physical_sensor', 'web_sensor', 'system_clock', 'memory',
        'schedule', 'assistant_action', 'initiative_runtime', 'initiative_assistant',
        'delivery', 'feedback', 'simulation'
    )),
    source_id TEXT,
    occurred_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL,
    confidence REAL NOT NULL DEFAULT 1.0 CHECK (
        confidence >= 0.0 AND confidence <= 1.0 AND confidence <> 'NaN'::real
    ),
    payload JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(payload) = 'object'),
    evidence_refs JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (JSONB_TYPEOF(evidence_refs) = 'array'),
    initiative_context JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(initiative_context) = 'object'),
    config_version TEXT NOT NULL CHECK (BTRIM(config_version) <> ''),
    rule_visible BOOLEAN NOT NULL DEFAULT FALSE,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'processed', 'rejected')),
    rejection_reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    processed_at TIMESTAMPTZ,
    PRIMARY KEY (user_id, event_seq),
    UNIQUE (user_id, event_id),
    UNIQUE (user_id, idempotency_key),
    CHECK (
        (status = 'pending' AND processed_at IS NULL AND rejection_reason IS NULL)
        OR (status = 'processed' AND processed_at IS NOT NULL AND rejection_reason IS NULL)
        OR (status = 'rejected' AND processed_at IS NOT NULL AND rejection_reason IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_cognitive_events_user_status_seq
    ON cognitive_events(user_id, status, event_seq);

CREATE INDEX IF NOT EXISTS idx_cognitive_events_user_received
    ON cognitive_events(user_id, received_at DESC, event_seq DESC);

CREATE TABLE IF NOT EXISTS cognitive_user_state (
    user_id UUID PRIMARY KEY,
    version BIGINT NOT NULL DEFAULT 0 CHECK (version >= 0),
    last_processed_event_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_processed_event_seq >= 0),
    runtime_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(runtime_snapshot) = 'object'),
    affect_state JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(affect_state) = 'object'),
    latest_user_affect_estimate JSONB,
    relationship_trust REAL NOT NULL DEFAULT 0.55 CHECK (
        relationship_trust >= 0.0 AND relationship_trust <= 1.0
        AND relationship_trust <> 'NaN'::real
    ),
    config_version TEXT NOT NULL DEFAULT 'cognition-v1',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS cognitive_thoughts (
    user_id UUID NOT NULL,
    thought_id TEXT NOT NULL CHECK (BTRIM(thought_id) <> ''),
    episode_id TEXT,
    kind TEXT NOT NULL,
    fact_status TEXT NOT NULL,
    status TEXT NOT NULL,
    content TEXT NOT NULL,
    confidence REAL NOT NULL CHECK (
        confidence >= 0.0 AND confidence <= 1.0 AND confidence <> 'NaN'::real
    ),
    expression_motivation REAL NOT NULL CHECK (
        expression_motivation >= 0.0 AND expression_motivation <= 1.0
        AND expression_motivation <> 'NaN'::real
    ),
    novelty REAL NOT NULL CHECK (
        novelty >= 0.0 AND novelty <= 1.0 AND novelty <> 'NaN'::real
    ),
    urgency REAL NOT NULL CHECK (
        urgency >= 0.0 AND urgency <= 1.0 AND urgency <> 'NaN'::real
    ),
    source_event_seq BIGINT NOT NULL,
    state_version BIGINT NOT NULL CHECK (state_version >= 1),
    snapshot JSONB NOT NULL CHECK (JSONB_TYPEOF(snapshot) = 'object'),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    expressed_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, thought_id),
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_cognitive_thoughts_user_status_expiry
    ON cognitive_thoughts(user_id, status, expires_at DESC);

CREATE INDEX IF NOT EXISTS idx_cognitive_thoughts_user_episode
    ON cognitive_thoughts(user_id, episode_id, created_at DESC);

CREATE TABLE IF NOT EXISTS initiative_candidates (
    user_id UUID NOT NULL,
    source_event_seq BIGINT NOT NULL,
    candidate_set_id TEXT NOT NULL CHECK (BTRIM(candidate_set_id) <> ''),
    dedupe_key TEXT NOT NULL CHECK (BTRIM(dedupe_key) <> ''),
    estimate_id TEXT,
    episode_id TEXT,
    thought_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('decided', 'rejected', 'expired', 'cancelled')),
    candidates JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (JSONB_TYPEOF(candidates) = 'array'),
    context_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(context_snapshot) = 'object'),
    lease_owner TEXT NOT NULL,
    lease_acquired_at TIMESTAMPTZ NOT NULL,
    lease_until TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ,
    config_version TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    decided_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, source_event_seq),
    UNIQUE (user_id, candidate_set_id),
    UNIQUE (user_id, dedupe_key),
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_initiative_candidates_user_status_created
    ON initiative_candidates(user_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS initiative_decisions (
    user_id UUID NOT NULL,
    source_event_seq BIGINT NOT NULL,
    decision_id TEXT NOT NULL CHECK (BTRIM(decision_id) <> ''),
    candidate_set_id TEXT NOT NULL CHECK (BTRIM(candidate_set_id) <> ''),
    estimate_id TEXT,
    estimate_fingerprint TEXT,
    episode_id TEXT,
    thought_id TEXT,
    chosen_action TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('selected', 'silent', 'blocked')),
    reason TEXT NOT NULL,
    reason_code TEXT NOT NULL,
    confidence REAL NOT NULL CHECK (
        confidence >= 0.0 AND confidence <= 1.0 AND confidence <> 'NaN'::real
    ),
    utility REAL NOT NULL CHECK (
        utility >= 0.0 AND utility <= 1.0 AND utility <> 'NaN'::real
    ),
    low_intensity BOOLEAN NOT NULL DEFAULT FALSE,
    score_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(score_snapshot) = 'object'),
    estimate_snapshot JSONB,
    affect_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(affect_snapshot) = 'object'),
    thought_snapshot JSONB,
    context_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(context_snapshot) = 'object'),
    candidates_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (JSONB_TYPEOF(candidates_snapshot) = 'array'),
    decision_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(decision_snapshot) = 'object'),
    delivery_attempted BOOLEAN NOT NULL DEFAULT FALSE CHECK (delivery_attempted = FALSE),
    delivery_status TEXT NOT NULL DEFAULT 'shadow_not_delivered' CHECK (delivery_status = 'shadow_not_delivered'),
    state_version BIGINT NOT NULL CHECK (state_version >= 1),
    config_version TEXT NOT NULL,
    evaluator_version TEXT NOT NULL,
    model_version TEXT,
    prompt_version TEXT,
    evaluated_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, source_event_seq),
    UNIQUE (user_id, decision_id),
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE,
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES initiative_candidates(user_id, source_event_seq)
        ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_initiative_decisions_user_evaluated
    ON initiative_decisions(user_id, evaluated_at DESC, source_event_seq DESC);

CREATE INDEX IF NOT EXISTS idx_initiative_decisions_user_episode
    ON initiative_decisions(user_id, episode_id, evaluated_at DESC);

CREATE TABLE IF NOT EXISTS initiative_feedback (
    user_id UUID NOT NULL,
    feedback_id TEXT NOT NULL CHECK (BTRIM(feedback_id) <> ''),
    idempotency_key TEXT NOT NULL CHECK (BTRIM(idempotency_key) <> ''),
    request_fingerprint TEXT NOT NULL CHECK (LENGTH(request_fingerprint) = 64),
    cognitive_event_seq BIGINT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('wrong_inference')),
    estimate_id TEXT NOT NULL,
    episode_id TEXT NOT NULL,
    estimate_fingerprint TEXT NOT NULL CHECK (BTRIM(estimate_fingerprint) <> ''),
    decision_id TEXT,
    affected_sources JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (JSONB_TYPEOF(affected_sources) = 'array'),
    reliability_delta REAL NOT NULL DEFAULT -0.05 CHECK (reliability_delta <> 'NaN'::real),
    reliability_expires_at TIMESTAMPTZ NOT NULL,
    trust_delta REAL NOT NULL DEFAULT 0.0 CHECK (trust_delta <> 'NaN'::real),
    payload JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (JSONB_TYPEOF(payload) = 'object'),
    recorded_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, feedback_id),
    UNIQUE (user_id, idempotency_key),
    UNIQUE (user_id, cognitive_event_seq),
    FOREIGN KEY (user_id, cognitive_event_seq)
        REFERENCES cognitive_events(user_id, event_seq)
        ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_initiative_feedback_user_recorded
    ON initiative_feedback(user_id, recorded_at DESC);
