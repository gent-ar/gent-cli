CREATE TABLE IF NOT EXISTS agent_chat_task_facts (
    conversation_id TEXT NOT NULL,
    projection_cursor INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    tool_use_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('snapshot', 'create', 'output', 'status', 'rename')),
    task_id TEXT,
    PRIMARY KEY (conversation_id, projection_cursor)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS agent_chat_task_facts_snapshots ON agent_chat_task_facts (conversation_id, projection_cursor, turn_id) WHERE kind = 'snapshot';
CREATE INDEX IF NOT EXISTS agent_chat_task_facts_creates ON agent_chat_task_facts (conversation_id, tool_use_id) WHERE kind = 'create';
