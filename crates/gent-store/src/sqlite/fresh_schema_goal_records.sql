CREATE TABLE IF NOT EXISTS conversation_goal_records (
    goal_id TEXT PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL,
    record_json TEXT NOT NULL
) WITHOUT ROWID;
