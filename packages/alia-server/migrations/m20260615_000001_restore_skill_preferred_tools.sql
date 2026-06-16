-- Restore preferred tool bindings for databases that recorded earlier skill
-- migrations before the junction table existed.

CREATE TABLE IF NOT EXISTS skill_preferred_tools (
    skill_id UUID NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    tool_id UUID NOT NULL REFERENCES tools(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ DEFAULT NOW(),
    PRIMARY KEY (skill_id, tool_id)
);

CREATE INDEX IF NOT EXISTS idx_skill_preferred_tools_tool_id
    ON skill_preferred_tools(tool_id);

-- Some early development databases used skill_tools for this relationship.
-- Keep it nullable-safe and copy anything present into the canonical table.
CREATE TABLE IF NOT EXISTS skill_tools (
    skill_id UUID NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    tool_id UUID NOT NULL REFERENCES tools(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ DEFAULT NOW(),
    PRIMARY KEY (skill_id, tool_id)
);

INSERT INTO skill_preferred_tools (skill_id, tool_id, created_at)
SELECT skill_id, tool_id, COALESCE(created_at, NOW())
FROM skill_tools
ON CONFLICT (skill_id, tool_id) DO NOTHING;
