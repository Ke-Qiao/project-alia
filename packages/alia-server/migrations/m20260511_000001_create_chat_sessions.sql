-- Migration: Create chat sessions and messages tables
-- Used for short-term conversational context, separate from the semantic memory graph.

CREATE TABLE IF NOT EXISTS chat_sessions (
    id UUID PRIMARY KEY,
    channel_id TEXT NOT NULL,
    creator_id TEXT,
    name TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Index for quick lookup of sessions on a specific channel
CREATE INDEX IF NOT EXISTS idx_chat_sessions_channel ON chat_sessions(channel_id);
-- Index for ordering sessions by recency
CREATE INDEX IF NOT EXISTS idx_chat_sessions_updated_at ON chat_sessions(updated_at DESC);

CREATE TABLE IF NOT EXISTS chat_messages (
    -- Public request IDs are scoped to the sender and thread. The server's
    -- message UUID is the independent identity used by the interaction host.
    client_request_id UUID,
    parts_digest TEXT CHECK (length(parts_digest) = 64),
    parts JSONB CHECK (jsonb_typeof(parts) = 'array'),
    audio_facts JSONB CHECK (audio_facts IS NULL OR (jsonb_typeof(audio_facts) = 'object' AND parts IS NOT NULL AND has_media)),
    has_media BOOLEAN NOT NULL DEFAULT FALSE,
    silent BOOLEAN NOT NULL DEFAULT FALSE,
    id UUID PRIMARY KEY,
    session_id UUID NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    user_id TEXT,            -- User who sent the message (if applicable)
    role TEXT NOT NULL,      -- 'user', 'assistant', 'system'
    content TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (session_id, user_id, client_request_id),
    CHECK (client_request_id IS NULL OR
           (role='user' AND user_id IS NOT NULL AND parts_digest IS NOT NULL AND parts IS NOT NULL)),
    CHECK (NOT silent OR client_request_id IS NOT NULL)
);

-- Index for retrieving chronological history of a session
CREATE INDEX IF NOT EXISTS idx_chat_messages_session_time ON chat_messages(session_id, created_at ASC);
