ALTER TABLE users DROP CONSTRAINT chk_users_role;
ALTER TABLE users ADD CONSTRAINT chk_users_role CHECK (role IN ('admin','maintainer','user'));

CREATE TABLE persona_versions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    persona_id uuid NOT NULL REFERENCES personas(id) ON DELETE CASCADE,
    version integer NOT NULL CHECK (version > 0),
    visibility text NOT NULL CHECK (visibility IN ('all','staff')),
    snapshot jsonb NOT NULL,
    example text,
    change_note text,
    published_by uuid REFERENCES users(id) ON DELETE SET NULL,
    published_at timestamptz NOT NULL DEFAULT now(),
    withdrawn boolean NOT NULL DEFAULT false,
    UNIQUE (persona_id, version),
    UNIQUE (persona_id, id)
);
INSERT INTO persona_versions (persona_id, version, visibility, snapshot, published_at)
SELECT id, 1, 'all', to_jsonb(p), updated_at FROM personas p;

ALTER TABLE user_active_persona ADD COLUMN version_id uuid;
UPDATE user_active_persona a SET version_id = v.id FROM persona_versions v WHERE v.persona_id = a.persona_id;
ALTER TABLE user_active_persona ADD FOREIGN KEY (persona_id, version_id)
    REFERENCES persona_versions(persona_id, id) ON DELETE CASCADE;

CREATE TABLE persona_drafts (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    base_version_id uuid REFERENCES persona_versions(id) ON DELETE CASCADE,
    fields jsonb NOT NULL,
    published_version_id uuid REFERENCES persona_versions(id) ON DELETE CASCADE
);
CREATE INDEX persona_private_drafts ON persona_drafts(owner_id) WHERE published_version_id IS NULL;

-- Both HTTP readers and the conversation prompt resolver use the same visibility rules.
CREATE FUNCTION visible_persona_versions(account_id uuid) RETURNS SETOF persona_versions
LANGUAGE sql STABLE AS $$
    SELECT v.* FROM persona_versions v JOIN personas p ON p.id = v.persona_id
    WHERE p.enabled AND NOT v.withdrawn AND (v.visibility = 'all' OR EXISTS (
        SELECT 1 FROM users u WHERE u.id = account_id AND u.status = 'active'
        AND u.role IN ('admin', 'maintainer')
    ))
$$;
-- A previously unconfigured account keeps the original system default across new publications.
-- An inaccessible or withdrawn pin falls back within its persona, then to the public system default.
CREATE FUNCTION active_persona_version(account_id uuid) RETURNS SETOF persona_versions
LANGUAGE sql STABLE AS $$
    SELECT v.* FROM visible_persona_versions(account_id) v
    JOIN personas p ON p.id = v.persona_id
    LEFT JOIN user_active_persona a ON a.user_id = account_id
    WHERE p.id = a.persona_id OR (p.is_system AND v.visibility = 'all')
    ORDER BY (v.id = a.version_id) DESC NULLS LAST, (p.id = a.persona_id) DESC NULLS LAST,
        p.sort_order, p.created_at, p.id,
        CASE WHEN p.id = a.persona_id THEN -v.version ELSE v.version END
    LIMIT 1
$$;
