-- Add 768-dimensional memory embeddings for lightweight local models.

CREATE EXTENSION IF NOT EXISTS vector;

INSERT INTO embedding_profiles
    (id, provider, model, dimensions, distance, vector_type)
VALUES
    (
        'generic.embedding.768.cosine.v1',
        'generic',
        'embedding-768',
        768,
        'cosine',
        'vector(768)'
    )
ON CONFLICT (id) DO NOTHING;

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
