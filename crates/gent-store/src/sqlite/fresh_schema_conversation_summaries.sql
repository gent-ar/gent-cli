CREATE TABLE conversation_summary_points (
    conversation_id TEXT PRIMARY KEY NOT NULL,
    covered_through INTEGER NOT NULL,
    asked_through INTEGER NOT NULL,
    turns INTEGER NOT NULL
) WITHOUT ROWID;
INSERT INTO conversation_summary_points (conversation_id, covered_through, asked_through, turns)
SELECT conversation_id, last_cursor, last_cursor, prompts FROM (
    SELECT c.conversation_id,
        (SELECT MAX(e.cursor) FROM agent_chat_transcript_events e WHERE e.conversation_id = c.conversation_id) AS last_cursor,
        (SELECT COALESCE(MAX(o.ordinal), 0) FROM conversation_message_ordinals o WHERE o.conversation_id = c.conversation_id) AS prompts
    FROM agent_chat_conversations c
)
WHERE last_cursor IS NOT NULL;
CREATE TABLE conversation_summary_settings (
    singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
    titles INTEGER NOT NULL CHECK (titles IN (0, 1)),
    recaps INTEGER NOT NULL CHECK (recaps IN (0, 1))
);
INSERT INTO conversation_summary_settings (singleton, titles, recaps) VALUES (1, 1, 1);
