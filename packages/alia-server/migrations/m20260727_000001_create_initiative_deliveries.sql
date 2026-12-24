-- Phase 3A: completed-only receipts for observation-driven Web initiative delivery.
-- Time may gate a decision, but this table never schedules or creates a candidate.

ALTER TABLE initiative_decisions
    DROP CONSTRAINT IF EXISTS initiative_decisions_delivery_attempted_check;

ALTER TABLE initiative_decisions
    DROP CONSTRAINT IF EXISTS initiative_decisions_delivery_status_check;

ALTER TABLE initiative_decisions
    ADD CONSTRAINT initiative_decisions_delivery_state_check CHECK (
        (delivery_attempted = FALSE AND delivery_status IN ('shadow_not_delivered', 'not_attempted'))
        OR (delivery_attempted = TRUE AND delivery_status = 'web_chat_persisted')
    );

CREATE TABLE IF NOT EXISTS initiative_deliveries (
    delivery_id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    source_event_seq BIGINT NOT NULL CHECK (source_event_seq >= 1),
    decision_id TEXT NOT NULL CHECK (BTRIM(decision_id) <> ''),
    episode_id TEXT NOT NULL CHECK (BTRIM(episode_id) <> ''),
    action TEXT NOT NULL CHECK (action IN ('comfort_statement', 'gentle_question')),
    delivery_kind TEXT NOT NULL CHECK (delivery_kind = 'affective_automatic'),
    observation_provenance TEXT NOT NULL CHECK (observation_provenance = 'operator_simulation'),
    channel TEXT NOT NULL CHECK (channel = 'web'),
    status TEXT NOT NULL CHECK (status = 'completed'),
    conversation_id UUID NOT NULL REFERENCES chat_sessions(id),
    message_id UUID NOT NULL REFERENCES chat_messages(id),
    conversation_event_id UUID NOT NULL REFERENCES conversation_events(id),
    turn_id UUID NOT NULL,
    content_fingerprint TEXT NOT NULL CHECK (LENGTH(content_fingerprint) = 64),
    accepted_at TIMESTAMPTZ NOT NULL,
    completed_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (user_id, source_event_seq),
    UNIQUE (user_id, decision_id),
    UNIQUE (user_id, episode_id, channel),
    UNIQUE (conversation_id, message_id),
    UNIQUE (conversation_id, conversation_event_id),
    FOREIGN KEY (user_id, source_event_seq)
        REFERENCES initiative_decisions(user_id, source_event_seq),
    CHECK (completed_at >= accepted_at)
);

CREATE INDEX IF NOT EXISTS idx_initiative_deliveries_user_completed
    ON initiative_deliveries(user_id, completed_at DESC, source_event_seq DESC);
