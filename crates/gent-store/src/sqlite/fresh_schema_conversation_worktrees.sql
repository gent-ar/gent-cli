CREATE TABLE IF NOT EXISTS agent_chat_conversation_worktrees (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    execution_path TEXT NOT NULL CHECK (length(execution_path) > 0),
    branch TEXT NOT NULL CHECK (length(branch) > 0)
);
DROP TABLE IF EXISTS git_operations;
