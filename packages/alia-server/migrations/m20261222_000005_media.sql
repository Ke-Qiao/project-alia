-- Unpublished and ready bytes never share a row. Only the latter can be referenced.
CREATE TABLE media_reservations (
    id UUID PRIMARY KEY,
    owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id UUID NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    size INTEGER NOT NULL CHECK (size BETWEEN 1 AND 2359296),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (clock_timestamp() + INTERVAL '45 seconds')
);
CREATE INDEX media_reservations_expiry ON media_reservations(expires_at);
CREATE TABLE web_media (
    media_id UUID PRIMARY KEY,
    owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id UUID NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    privacy_epoch BIGINT NOT NULL,
    relationship_epoch BIGINT NOT NULL,
    deployment TEXT NOT NULL,
    preview_only BOOLEAN NOT NULL,
    allow_history BOOLEAN NOT NULL,
    CHECK (NOT (preview_only AND allow_history)),
    mime_type TEXT NOT NULL,
    metadata JSONB NOT NULL,
    digest TEXT NOT NULL CHECK (length(digest)=64),
    bytes BYTEA NOT NULL CHECK (octet_length(bytes) BETWEEN 1 AND 2359296),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (clock_timestamp() + INTERVAL '15 minutes')
);
CREATE INDEX web_media_expiry ON web_media(expires_at);
CREATE INDEX web_media_owner ON web_media(owner_id,session_id);

-- Keep source position and provenance after expiry, without retaining any bytes.
CREATE TABLE message_media (
    message_id UUID NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 0 AND 15),
    media_id UUID NOT NULL,
    derived BOOLEAN NOT NULL,
    allow_history BOOLEAN NOT NULL,
    PRIMARY KEY(message_id, ordinal)
);
CREATE INDEX message_media_object ON message_media(media_id);

CREATE TABLE execution_media (
    media_id UUID PRIMARY KEY,
    effect_id UUID NOT NULL REFERENCES execution_effects(effect_id) ON DELETE CASCADE,
    claim_id UUID NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 128),
    mime_type TEXT NOT NULL,
    bytes BYTEA NOT NULL CHECK(octet_length(bytes) BETWEEN 1 AND 524288),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (clock_timestamp() + INTERVAL '15 minutes'),
    UNIQUE(effect_id,ordinal)
);
CREATE INDEX execution_media_expiry ON execution_media(expires_at);

-- Permission predicates are shared by previews, admission, history and every send.
CREATE VIEW active_web_media AS
SELECT m.* FROM web_media m
JOIN chat_sessions s ON s.id=m.session_id AND s.channel_id='web' AND s.creator_id=m.owner_id::text
JOIN users u ON u.id=m.owner_id AND u.status='active'
JOIN memory_privacy_state p ON p.user_id=u.id AND p.privacy_epoch=m.privacy_epoch
JOIN relationship_authority r ON r.owner_id=u.id AND r.relationship_epoch=m.relationship_epoch
WHERE m.expires_at>clock_timestamp();

-- Replays must check the exact media set consumed by the generation, even
-- when the follow-up itself contained only text.
CREATE TABLE turn_history_media (
    message_id UUID NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    media_id UUID NOT NULL,
    PRIMARY KEY(message_id, media_id)
);

-- No API can replace bytes, change an interval, expand a grant or renew a UUID.
CREATE FUNCTION protect_web_media() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.expires_at>OLD.expires_at OR
       ROW(NEW.media_id,NEW.owner_id,NEW.session_id,NEW.privacy_epoch,NEW.relationship_epoch,
           NEW.deployment,NEW.preview_only,NEW.allow_history,NEW.mime_type,NEW.metadata,NEW.digest,NEW.bytes)
       IS DISTINCT FROM
       ROW(OLD.media_id,OLD.owner_id,OLD.session_id,OLD.privacy_epoch,OLD.relationship_epoch,
           OLD.deployment,OLD.preview_only,OLD.allow_history,OLD.mime_type,OLD.metadata,OLD.digest,OLD.bytes)
    THEN RAISE EXCEPTION 'Media object is immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER immutable_media BEFORE UPDATE ON web_media FOR EACH ROW EXECUTE FUNCTION protect_web_media();

CREATE FUNCTION protect_web_parts() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.client_request_id IS NOT NULL AND
       ROW(NEW.client_request_id,NEW.parts_digest,NEW.parts,NEW.has_media)
       IS DISTINCT FROM ROW(OLD.client_request_id,OLD.parts_digest,OLD.parts,OLD.has_media)
    THEN RAISE EXCEPTION 'Web input is immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER immutable_web_parts BEFORE UPDATE OF client_request_id,parts_digest,parts,has_media
    ON chat_messages FOR EACH ROW EXECUTE FUNCTION protect_web_parts();
