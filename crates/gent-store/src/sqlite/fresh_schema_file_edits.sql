CREATE TABLE IF NOT EXISTS agent_chat_file_edits (
    edit_id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    path TEXT NOT NULL,
    before_version TEXT NOT NULL,
    before_bytes BLOB,
    after_version TEXT,
    patch TEXT,
    conversation_patch TEXT
);
CREATE INDEX IF NOT EXISTS agent_chat_file_edits_by_path ON agent_chat_file_edits (conversation_id, path, edit_id);
