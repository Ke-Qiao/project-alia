CREATE TABLE conversation_focus_states (
    session_id UUID PRIMARY KEY REFERENCES chat_sessions(id) ON DELETE CASCADE,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    anchor_message_id UUID REFERENCES chat_messages(id) ON DELETE SET NULL,
    anchor_created_at TIMESTAMPTZ NOT NULL,
    privacy_epoch BIGINT NOT NULL CHECK (privacy_epoch >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX conversation_focus_states_user_idx ON conversation_focus_states(user_id);

CREATE FUNCTION erase_working_focus_on_privacy_change()
RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    DELETE FROM conversation_focus_states WHERE user_id = NEW.user_id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER memory_privacy_erase_working_focus
    AFTER UPDATE OF privacy_epoch ON memory_privacy_state
    FOR EACH ROW WHEN (NEW.privacy_epoch IS DISTINCT FROM OLD.privacy_epoch)
    EXECUTE FUNCTION erase_working_focus_on_privacy_change();
