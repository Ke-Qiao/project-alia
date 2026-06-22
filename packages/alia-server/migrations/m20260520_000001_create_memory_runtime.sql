-- Built-in Memory Runtime schema.
--
-- Canonical memory is provider-neutral. Embeddings are stored in profile-
-- specific side tables so future 768/1024/3072-dimensional profiles do not change
-- memory_items.

CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE IF NOT EXISTS embedding_profiles (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    dimensions INTEGER NOT NULL CHECK (dimensions > 0),
    distance TEXT NOT NULL CHECK (distance IN ('cosine', 'l2', 'inner_product')),
    vector_type TEXT NOT NULL DEFAULT 'vector',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO embedding_profiles
    (id, provider, model, dimensions, distance, vector_type)
VALUES
    (
        'openai.text-embedding-3-small.1536.cosine.v1',
        'openai',
        'text-embedding-3-small',
        1536,
        'cosine',
        'vector(1536)'
    )
ON CONFLICT (id) DO NOTHING;

INSERT INTO embedding_profiles
    (id, provider, model, dimensions, distance, vector_type)
VALUES
    (
        'openai.text-embedding-3-large.3072.cosine.v1',
        'openai',
        'text-embedding-3-large',
        3072,
        'cosine',
        'vector(3072)'
    ),
    (
        'generic.embedding.1024.cosine.v1',
        'generic',
        'embedding-1024',
        1024,
        'cosine',
        'vector(1024)'
    ),
    (
        'generic.embedding.768.cosine.v1',
        'generic',
        'embedding-768',
        768,
        'cosine',
        'vector(768)'
    )
ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS memory_items (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL,
    user_id UUID,
    conversation_id UUID,

    kind TEXT NOT NULL CHECK (
        kind IN (
            'episodic',
            'semantic',
            'preference',
            'social',
            'affective_pattern',
            'system',
            'project',
            'boundary'
        )
    ),
    scope TEXT NOT NULL CHECK (scope IN ('turn', 'session', 'user', 'global', 'device')),

    memory_layer TEXT NOT NULL,
    node_type TEXT NOT NULL,
    content TEXT NOT NULL,
    summary TEXT,

    confidence REAL NOT NULL DEFAULT 0.5 CHECK (confidence >= 0.0 AND confidence <= 1.0),
    salience REAL NOT NULL DEFAULT 0.5 CHECK (salience >= 0.0 AND salience <= 1.0),
    importance REAL NOT NULL DEFAULT 0.5 CHECK (importance >= 0.0 AND importance <= 1.0),

    emotional_valence REAL CHECK (emotional_valence >= -1.0 AND emotional_valence <= 1.0),
    emotional_arousal REAL CHECK (emotional_arousal >= 0.0 AND emotional_arousal <= 1.0),

    affect_tags TEXT[] NOT NULL DEFAULT '{}',
    topic_tags TEXT[] NOT NULL DEFAULT '{}',
    source_event_ids UUID[] NOT NULL DEFAULT '{}',
    evidence JSONB NOT NULL DEFAULT '{}',
    metadata JSONB NOT NULL DEFAULT '{}',

    status TEXT NOT NULL DEFAULT 'active' CHECK (
        status IN ('active', 'superseded', 'rejected', 'expired')
    ),
    superseded_by UUID REFERENCES memory_items(id),

    visibility TEXT NOT NULL DEFAULT 'internal' CHECK (
        visibility IN ('user_visible', 'internal', 'private_runtime')
    ),
    sensitive BOOLEAN NOT NULL DEFAULT FALSE,

    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_accessed_at TIMESTAMPTZ,
    access_count INTEGER NOT NULL DEFAULT 0,
    expires_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS memory_items_user_kind_status_idx
    ON memory_items (tenant_id, user_id, kind, status);

CREATE INDEX IF NOT EXISTS memory_items_scope_status_idx
    ON memory_items (tenant_id, scope, status);

CREATE INDEX IF NOT EXISTS memory_items_topic_tags_gin_idx
    ON memory_items USING GIN (topic_tags);

CREATE INDEX IF NOT EXISTS memory_items_affect_tags_gin_idx
    ON memory_items USING GIN (affect_tags);

CREATE INDEX IF NOT EXISTS memory_items_metadata_gin_idx
    ON memory_items USING GIN (metadata);

CREATE TABLE IF NOT EXISTS memory_embeddings_1536 (
    memory_id UUID NOT NULL REFERENCES memory_items(id) ON DELETE CASCADE,
    profile_id TEXT NOT NULL REFERENCES embedding_profiles(id),
    embedding vector(1536) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (memory_id, profile_id)
);

CREATE INDEX IF NOT EXISTS memory_embeddings_1536_hnsw_cosine_idx
    ON memory_embeddings_1536
    USING hnsw (embedding vector_cosine_ops);

CREATE INDEX IF NOT EXISTS memory_embeddings_1536_profile_idx
    ON memory_embeddings_1536 (profile_id);

CREATE TABLE IF NOT EXISTS memory_embeddings_1024 (
    memory_id UUID NOT NULL REFERENCES memory_items(id) ON DELETE CASCADE,
    profile_id TEXT NOT NULL REFERENCES embedding_profiles(id),
    embedding vector(1024) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (memory_id, profile_id)
);

CREATE INDEX IF NOT EXISTS memory_embeddings_1024_hnsw_cosine_idx
    ON memory_embeddings_1024
    USING hnsw (embedding vector_cosine_ops);

CREATE INDEX IF NOT EXISTS memory_embeddings_1024_profile_idx
    ON memory_embeddings_1024 (profile_id);

CREATE TABLE IF NOT EXISTS memory_embeddings_768 (
    memory_id UUID NOT NULL REFERENCES memory_items(id) ON DELETE CASCADE,
    profile_id TEXT NOT NULL REFERENCES embedding_profiles(id),
    embedding vector(768) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (memory_id, profile_id)
);

CREATE INDEX IF NOT EXISTS memory_embeddings_768_hnsw_cosine_idx
    ON memory_embeddings_768
    USING hnsw (embedding vector_cosine_ops);

CREATE INDEX IF NOT EXISTS memory_embeddings_768_profile_idx
    ON memory_embeddings_768 (profile_id);

CREATE TABLE IF NOT EXISTS memory_nodes (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL,
    user_id UUID,
    node_type TEXT NOT NULL CHECK (
        node_type IN (
            'user',
            'assistant',
            'topic',
            'entity',
            'preference',
            'event',
            'project',
            'routine',
            'boundary',
            'affect_pattern',
            'device',
            'memory'
        )
    ),
    node_key TEXT NOT NULL,
    label TEXT NOT NULL,
    embedding vector(1536),
    properties JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, user_id, node_type, node_key)
);

-- Earlier development schemas created memory_nodes without tenant_id/node_key/
-- label/properties and with legacy NOT NULL columns. Upgrade those tables in
-- place so existing developer databases can keep moving.
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS tenant_id UUID;
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS node_key TEXT;
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS label TEXT;
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS properties JSONB NOT NULL DEFAULT '{}';
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS memory_layer TEXT;
ALTER TABLE memory_nodes ADD COLUMN IF NOT EXISTS content TEXT;
ALTER TABLE memory_nodes ALTER COLUMN memory_layer DROP NOT NULL;
ALTER TABLE memory_nodes ALTER COLUMN content DROP NOT NULL;

UPDATE memory_nodes
SET tenant_id = '00000000-0000-0000-0000-000000000000'
WHERE tenant_id IS NULL;

UPDATE memory_nodes
SET node_key = id::text
WHERE node_key IS NULL;

UPDATE memory_nodes
SET label = id::text
WHERE label IS NULL;

ALTER TABLE memory_nodes ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE memory_nodes ALTER COLUMN user_id DROP NOT NULL;
ALTER TABLE memory_nodes ALTER COLUMN node_key SET NOT NULL;
ALTER TABLE memory_nodes ALTER COLUMN label SET NOT NULL;

CREATE INDEX IF NOT EXISTS memory_nodes_user_type_idx
    ON memory_nodes (tenant_id, user_id, node_type);

CREATE INDEX IF NOT EXISTS memory_nodes_properties_gin_idx
    ON memory_nodes USING GIN (properties);

CREATE UNIQUE INDEX IF NOT EXISTS memory_nodes_tenant_user_type_key_idx
    ON memory_nodes (tenant_id, user_id, node_type, node_key);

CREATE TABLE IF NOT EXISTS memory_edges (
    id UUID PRIMARY KEY,
    tenant_id UUID NOT NULL,
    user_id UUID,
    src_node_id UUID NOT NULL REFERENCES memory_nodes(id) ON DELETE CASCADE,
    dst_node_id UUID NOT NULL REFERENCES memory_nodes(id) ON DELETE CASCADE,
    relation TEXT NOT NULL CHECK (
        relation IN (
            'PREFERS',
            'DISLIKES',
            'MENTIONED',
            'RELATED_TO',
            'WORKING_ON',
            'TRIGGERED_BY',
            'SOOTHED_BY',
            'CONTRADICTS',
            'SUPERSEDES',
            'EVIDENCED_BY',
            'BOUNDARY_FOR',
            'USES_DEVICE'
        )
    ),
    weight REAL NOT NULL DEFAULT 1.0 CHECK (weight >= 0.0),
    confidence REAL NOT NULL DEFAULT 0.5 CHECK (confidence >= 0.0 AND confidence <= 1.0),
    evidence_memory_id UUID REFERENCES memory_items(id) ON DELETE SET NULL,
    properties JSONB NOT NULL DEFAULT '{}',
    valid_from TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    valid_to TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, user_id, src_node_id, dst_node_id, relation, evidence_memory_id)
);

-- Upgrade legacy memory_edges tables that used source_id/target_id/
-- relation_type naming before the runtime graph schema stabilized.
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS tenant_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS user_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS src_node_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS dst_node_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS relation TEXT;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS confidence REAL NOT NULL DEFAULT 0.5;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS evidence_memory_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS properties JSONB NOT NULL DEFAULT '{}';
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS valid_from TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS valid_to TIMESTAMPTZ;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS source_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS target_id UUID;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS relation_type TEXT;
ALTER TABLE memory_edges ADD COLUMN IF NOT EXISTS metadata JSONB;
ALTER TABLE memory_edges ALTER COLUMN source_id DROP NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN target_id DROP NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN relation_type DROP NOT NULL;

UPDATE memory_edges
SET src_node_id = source_id
WHERE src_node_id IS NULL AND source_id IS NOT NULL;

UPDATE memory_edges
SET dst_node_id = target_id
WHERE dst_node_id IS NULL AND target_id IS NOT NULL;

UPDATE memory_edges
SET relation = relation_type
WHERE relation IS NULL AND relation_type IS NOT NULL;

UPDATE memory_edges
SET properties = metadata
WHERE properties = '{}'::jsonb AND metadata IS NOT NULL;

UPDATE memory_edges
SET tenant_id = '00000000-0000-0000-0000-000000000000'
WHERE tenant_id IS NULL;

UPDATE memory_edges
SET relation = 'RELATED_TO'
WHERE relation IS NULL OR relation = '';

UPDATE memory_edges
SET weight = 1.0
WHERE weight IS NULL;

UPDATE memory_edges
SET created_at = NOW()
WHERE created_at IS NULL;

ALTER TABLE memory_edges ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN src_node_id SET NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN dst_node_id SET NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN relation SET NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN weight SET DEFAULT 1.0;
ALTER TABLE memory_edges ALTER COLUMN weight SET NOT NULL;
ALTER TABLE memory_edges ALTER COLUMN created_at SET DEFAULT NOW();
ALTER TABLE memory_edges ALTER COLUMN created_at SET NOT NULL;

CREATE INDEX IF NOT EXISTS memory_edges_src_idx
    ON memory_edges (tenant_id, user_id, src_node_id, relation);

CREATE INDEX IF NOT EXISTS memory_edges_dst_idx
    ON memory_edges (tenant_id, user_id, dst_node_id, relation);

CREATE INDEX IF NOT EXISTS memory_edges_relation_idx
    ON memory_edges (tenant_id, user_id, relation);

CREATE UNIQUE INDEX IF NOT EXISTS memory_edges_runtime_unique_idx
    ON memory_edges (tenant_id, user_id, src_node_id, dst_node_id, relation, evidence_memory_id);
