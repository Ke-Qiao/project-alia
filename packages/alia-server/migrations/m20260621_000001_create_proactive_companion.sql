CREATE TABLE IF NOT EXISTS proactive_user_state (
    user_id UUID PRIMARY KEY,
    conversation_id UUID REFERENCES chat_sessions(id) ON DELETE SET NULL,
    daily_budget_date DATE,
    attempts_today INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    cooldown_until TIMESTAMPTZ,
    last_attempt_id UUID,
    last_attempt_at TIMESTAMPTZ,
    last_spoken_at TIMESTAMPTZ,
    less_often_level INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS proactive_attempts (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    conversation_id UUID REFERENCES chat_sessions(id) ON DELETE SET NULL,
    turn_id UUID,
    trigger_type TEXT NOT NULL,
    trigger_source TEXT NOT NULL DEFAULT 'manual',
    reason TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('candidate', 'suppressed', 'spoken', 'failed', 'feedback')),
    manual_override BOOLEAN NOT NULL DEFAULT FALSE,
    policy_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb,
    suppression_reason TEXT,
    message_preview TEXT,
    feedback TEXT CHECK (feedback IS NULL OR feedback IN ('later', 'less_often', 'helpful')),
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    resolved_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_proactive_attempts_user_created
    ON proactive_attempts(user_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_proactive_attempts_user_status
    ON proactive_attempts(user_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_proactive_attempts_conversation_turn
    ON proactive_attempts(conversation_id, turn_id);
