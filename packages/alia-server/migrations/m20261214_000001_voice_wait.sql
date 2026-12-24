-- A replacement accepted during an explicit pause must survive reconnect
-- without granting the new transport permission to dispatch or speak.
ALTER TABLE voice_todos ADD COLUMN awaiting_continue BOOLEAN NOT NULL DEFAULT FALSE;
