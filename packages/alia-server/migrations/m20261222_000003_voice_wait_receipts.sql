-- One durable work item across corrections, pauses and receipt-only turns.
-- A terminal item is retained for reconciliation but can never dispatch again.
ALTER TABLE voice_todos
    ADD COLUMN deadline_at TIMESTAMPTZ NOT NULL DEFAULT (clock_timestamp() + interval '120 seconds'),
    ADD COLUMN model_generation UUID,
    ADD COLUMN persona_scope TEXT NOT NULL,
    ADD COLUMN attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count BETWEEN 0 AND 16),
    ADD COLUMN attempt_usage JSONB NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN receipt_claimed BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN terminal TEXT CHECK (terminal IN ('expired','cancelled','native_state_lost','attempt_limit'));

CREATE FUNCTION stamp_voice_persona() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.persona_scope := conversation_persona_scope(NEW.owner_id);
    RETURN NEW;
END;
$$;
CREATE TRIGGER voice_persona BEFORE INSERT ON voice_todos
    FOR EACH ROW EXECUTE FUNCTION stamp_voice_persona();

CREATE INDEX voice_wait_dependency ON voice_todos(owner_id, lookup_attempt)
    WHERE terminal IS NULL AND NOT receipt_claimed;

-- Hints contain no text, tool arguments or receipts. The listener re-reads the
-- original ledger under the task lock after LISTEN and after each notification.
CREATE FUNCTION notify_voice_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'voice_todos' THEN
        PERFORM pg_notify('alia_voice_' || NEW.id::text, '');
    ELSE
        PERFORM pg_notify('alia_voice_' || t.id::text, '')
        FROM voice_todos t
        WHERE t.owner_id=NEW.user_id AND t.lookup_attempt=NEW.request_id
            AND t.terminal IS NULL AND NOT t.receipt_claimed;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER voice_effect_receipt AFTER INSERT OR UPDATE OF status ON execution_effects
    FOR EACH ROW WHEN (NEW.status IN ('succeeded','failed','cancelled'))
    EXECUTE FUNCTION notify_voice_receipt();

CREATE TRIGGER voice_admission_receipt AFTER UPDATE OF admission_rejections ON voice_todos
    FOR EACH ROW WHEN (OLD.admission_rejections IS DISTINCT FROM NEW.admission_rejections)
    EXECUTE FUNCTION notify_voice_receipt();
