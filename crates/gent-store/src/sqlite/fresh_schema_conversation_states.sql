CREATE TABLE agent_chat_conversation_states (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    pinned_at_unix_ms INTEGER,
    archived_at_unix_ms INTEGER,
    settled_at_unix_ms INTEGER,
    snoozed_until_unix_ms INTEGER,
    marked_unread INTEGER NOT NULL DEFAULT 0 CHECK (marked_unread IN (0, 1)),
    completed_cursor INTEGER NOT NULL DEFAULT 0,
    visited_cursor INTEGER NOT NULL DEFAULT 0,
    resume_at_reset INTEGER NOT NULL DEFAULT 0 CHECK (resume_at_reset IN (0, 1)),
    resume_turn_id TEXT,
    resume_at_unix_ms INTEGER,
    resume_attempt INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX agent_chat_conversation_states_snoozed ON agent_chat_conversation_states (snoozed_until_unix_ms) WHERE snoozed_until_unix_ms IS NOT NULL;
CREATE INDEX agent_chat_conversation_states_resuming ON agent_chat_conversation_states (resume_at_reset, resume_at_unix_ms) WHERE resume_at_reset = 1;
DROP TRIGGER IF EXISTS agent_chat_conversation_projection_recency;
CREATE TRIGGER agent_chat_conversation_projection_recency
AFTER INSERT ON agent_chat_projection_events
WHEN substr(NEW.source_event_id, 1, 14) <> 'summary:state:'
BEGIN
    UPDATE agent_chat_conversations
    SET updated_at_unix_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE conversation_id = NEW.conversation_id;
END;
CREATE TRIGGER agent_chat_conversation_state_turn_ended
AFTER UPDATE OF phase ON turns
WHEN NEW.phase IN ('completed', 'failed') AND NEW.phase <> OLD.phase
    AND EXISTS (SELECT 1 FROM agent_chat_conversations WHERE conversation_id = NEW.conversation_id)
BEGIN
    INSERT OR IGNORE INTO agent_chat_conversation_states (conversation_id) VALUES (NEW.conversation_id);
    UPDATE agent_chat_conversation_states
    SET completed_cursor = (SELECT COALESCE(MAX(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'agent_chat_projection_events'),
        settled_at_unix_ms = CASE NEW.phase WHEN 'failed' THEN NULL ELSE settled_at_unix_ms END,
        snoozed_until_unix_ms = CASE NEW.phase WHEN 'failed' THEN NULL ELSE snoozed_until_unix_ms END,
        resume_attempt = CASE NEW.phase WHEN 'completed' THEN 0 ELSE resume_attempt END
    WHERE conversation_id = NEW.conversation_id;
END;
CREATE TRIGGER agent_chat_conversation_state_permission_requested
AFTER INSERT ON pending_provider_permissions
BEGIN
    UPDATE agent_chat_conversation_states
    SET settled_at_unix_ms = NULL, snoozed_until_unix_ms = NULL
    WHERE conversation_id = NEW.conversation_id
      AND (settled_at_unix_ms IS NOT NULL OR snoozed_until_unix_ms IS NOT NULL);
END;
CREATE TRIGGER agent_chat_conversation_state_prompt_admitted
AFTER INSERT ON agent_chat_transcript_events
WHEN NEW.kind = 'userMessage' AND NEW.origin_json IS NOT NULL
BEGIN
    UPDATE agent_chat_conversation_states
    SET resume_at_unix_ms = NULL
    WHERE conversation_id = NEW.conversation_id AND resume_at_unix_ms IS NOT NULL;
    UPDATE agent_chat_conversation_states
    SET settled_at_unix_ms = NULL, snoozed_until_unix_ms = NULL, resume_attempt = 0
    WHERE conversation_id = NEW.conversation_id
      AND json_extract(NEW.origin_json, '$.kind') = 'user';
END;
