CREATE TABLE installation_claim (singleton BOOLEAN PRIMARY KEY CHECK (singleton));
INSERT INTO installation_claim SELECT TRUE WHERE EXISTS (SELECT 1 FROM users);
CREATE TABLE account_sessions (id UUID PRIMARY KEY, user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE, revoked BOOLEAN NOT NULL DEFAULT FALSE);
ALTER TABLE refresh_tokens ADD COLUMN session_id UUID REFERENCES account_sessions(id) ON DELETE CASCADE;
UPDATE refresh_tokens SET revoked_at = CURRENT_TIMESTAMP WHERE revoked_at IS NULL;
