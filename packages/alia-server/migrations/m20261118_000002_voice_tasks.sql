CREATE TABLE voice_todos (
    id UUID PRIMARY KEY, owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE, channel TEXT NOT NULL,
    privacy BIGINT NOT NULL, relationship BIGINT NOT NULL, received TIMESTAMPTZ NOT NULL,
    live BOOLEAN NOT NULL DEFAULT FALSE,
    revision INTEGER NOT NULL, notice TEXT, ordinal INTEGER NOT NULL,
    attempt UUID UNIQUE, lookup_attempt UUID, external_started BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX voice_todos_owner ON voice_todos(owner_id, channel, privacy, relationship);
