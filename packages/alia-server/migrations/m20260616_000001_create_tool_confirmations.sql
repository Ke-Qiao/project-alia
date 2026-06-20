-- Migration: Create tool confirmation queue for user-approved tool execution.

CREATE TABLE IF NOT EXISTS tool_confirmations (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    session_id UUID REFERENCES chat_sessions(id) ON DELETE CASCADE,
    turn_id UUID,
    call_id TEXT NOT NULL,
    source TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    arguments JSONB NOT NULL DEFAULT '{}',
    message TEXT NOT NULL,
    status TEXT NOT NULL,
    continuation JSONB,
    result JSONB,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL,
    resolved_at TIMESTAMPTZ,
    CONSTRAINT chk_tool_confirmations_source
        CHECK (source IN ('chat', 'manual')),
    CONSTRAINT chk_tool_confirmations_status
        CHECK (status IN ('pending', 'rejected', 'executed', 'failed', 'expired'))
);

CREATE INDEX IF NOT EXISTS idx_tool_confirmations_user_status
    ON tool_confirmations(user_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_tool_confirmations_session_turn
    ON tool_confirmations(session_id, turn_id, status);
