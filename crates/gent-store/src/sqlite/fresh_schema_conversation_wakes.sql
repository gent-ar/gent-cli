CREATE TABLE IF NOT EXISTS agent_chat_conversation_wakes (
    child_conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    host_epoch INTEGER NOT NULL,
    armed_cursor INTEGER NOT NULL
);
