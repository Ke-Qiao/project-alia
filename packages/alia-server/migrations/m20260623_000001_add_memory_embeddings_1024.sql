-- Add 1024-dimensional memory embeddings for local lightweight models.

CREATE EXTENSION IF NOT EXISTS vector;

INSERT INTO embedding_profiles
    (id, provider, model, dimensions, distance, vector_type)
VALUES
    (
        'generic.embedding.1024.cosine.v1',
        'generic',
        'embedding-1024',
        1024,
        'cosine',
        'vector(1024)'
    )
ON CONFLICT (id) DO NOTHING;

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
