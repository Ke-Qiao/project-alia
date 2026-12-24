ALTER TABLE voice_todos
    ADD COLUMN admission_key TEXT,
    ADD COLUMN admission_rejections JSONB NOT NULL DEFAULT '{}'::jsonb;
