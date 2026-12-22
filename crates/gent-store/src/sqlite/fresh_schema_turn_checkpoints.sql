ALTER TABLE agent_chat_file_checkpoints ADD COLUMN turn_id TEXT;
ALTER TABLE agent_chat_file_checkpoints ADD COLUMN boundary TEXT NOT NULL DEFAULT 'turnEnd' CHECK (boundary IN ('turnStart', 'turnEnd'));
ALTER TABLE agent_chat_file_checkpoints ADD COLUMN commit_oid TEXT;
ALTER TABLE agent_chat_file_checkpoints ADD COLUMN changed_files_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE agent_chat_file_checkpoints ADD COLUMN changed_files_truncated INTEGER NOT NULL DEFAULT 0 CHECK (changed_files_truncated IN (0, 1));
DROP TABLE IF EXISTS agent_chat_checkpoint_files;
