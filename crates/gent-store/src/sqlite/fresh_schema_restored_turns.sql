CREATE TABLE IF NOT EXISTS agent_chat_hidden_turns (
    turn_id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS agent_chat_hidden_turns_by_conversation ON agent_chat_hidden_turns (conversation_id);
CREATE TABLE IF NOT EXISTS agent_chat_checkpoint_restore_replies (
    idempotency_key TEXT PRIMARY KEY NOT NULL REFERENCES receipts(idempotency_key),
    reply_json TEXT NOT NULL
) WITHOUT ROWID;
