CREATE TABLE IF NOT EXISTS agent_chat_edited_files (
    conversation_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    path TEXT NOT NULL,
    cursor INTEGER NOT NULL,
    PRIMARY KEY (conversation_id, run_id, path, turn_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS agent_chat_edited_files_recent ON agent_chat_edited_files (conversation_id, run_id, cursor);
CREATE INDEX IF NOT EXISTS agent_chat_edited_files_by_turn ON agent_chat_edited_files (conversation_id, turn_id);
