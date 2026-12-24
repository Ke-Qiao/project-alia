CREATE INDEX memory_items_intraday_lookup_idx
    ON memory_items (tenant_id, user_id, created_at DESC, id DESC)
    WHERE memory_layer = 'episodic' AND COALESCE(metadata->>'retention', '') = 'intraday'
      AND status = 'active' AND NOT sensitive AND visibility <> 'private_runtime';
