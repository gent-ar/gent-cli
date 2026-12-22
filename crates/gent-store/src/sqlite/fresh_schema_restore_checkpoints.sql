ALTER TABLE agent_chat_file_checkpoints ADD COLUMN before_restore INTEGER NOT NULL DEFAULT 0 CHECK (before_restore IN (0, 1));
ALTER TABLE agent_chat_file_checkpoints ADD COLUMN hidden_turns_json TEXT NOT NULL DEFAULT '[]';
