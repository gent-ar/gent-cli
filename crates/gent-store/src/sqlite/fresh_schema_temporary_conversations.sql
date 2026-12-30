CREATE TABLE IF NOT EXISTS agent_chat_temporary_conversations (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    events_after INTEGER NOT NULL,
    discarded INTEGER NOT NULL DEFAULT 0 CHECK (discarded IN (0, 1))
) WITHOUT ROWID;
