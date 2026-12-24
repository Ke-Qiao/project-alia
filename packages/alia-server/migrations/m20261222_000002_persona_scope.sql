-- Scope conversational evidence to the actual published snapshot and effective
-- overrides. Timestamps on overrides do not change the meaning of the prompt.
CREATE FUNCTION conversation_persona_scope(account_id uuid) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT encode(sha256(convert_to(jsonb_build_array(
        v.id, v.snapshot, o.greeting, o.behavior_guidelines,
        o.personality_traits, o.voice_config
    )::text, 'UTF8')), 'hex')
    FROM (VALUES (account_id)) AS owner(id)
    LEFT JOIN LATERAL active_persona_version(owner.id) v ON TRUE
    LEFT JOIN user_persona_overrides o ON o.user_id=owner.id AND o.persona_id=v.persona_id
$$;

-- Fresh schemas only. A row with no user authority is never a conversation
-- source. The database derives these stamps, never the browser or model.
ALTER TABLE chat_messages ADD COLUMN persona_scope text;
ALTER TABLE memory_items ADD COLUMN persona_scope text;
ALTER TABLE llm_cache ADD COLUMN persona_scope text NOT NULL;
CREATE FUNCTION stamp_conversation_persona() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    account_id uuid;
BEGIN
    IF TG_TABLE_NAME='chat_messages' THEN
        SELECT u.id INTO account_id FROM chat_sessions s JOIN users u ON s.creator_id=u.id::text
        WHERE s.id=NEW.session_id;
    ELSE
        account_id := NEW.user_id;
    END IF;
    IF account_id IS NOT NULL THEN
        NEW.persona_scope := conversation_persona_scope(account_id);
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER message_persona BEFORE INSERT ON chat_messages
    FOR EACH ROW EXECUTE FUNCTION stamp_conversation_persona();
CREATE TRIGGER memory_persona BEFORE INSERT ON memory_items
    FOR EACH ROW EXECUTE FUNCTION stamp_conversation_persona();
CREATE TRIGGER cache_persona BEFORE INSERT ON llm_cache
    FOR EACH ROW EXECUTE FUNCTION stamp_conversation_persona();
DROP INDEX llm_cache_private_key;
CREATE UNIQUE INDEX llm_cache_private_key ON llm_cache(user_id,persona_scope,scope,query_hash);
