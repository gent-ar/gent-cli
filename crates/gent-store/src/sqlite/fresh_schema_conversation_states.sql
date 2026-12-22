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
CREATE TABLE provider_rate_limits (
    provider TEXT NOT NULL,
    limit_window TEXT NOT NULL,
    window_minutes INTEGER,
    used_percent INTEGER,
    resets_at INTEGER,
    exhausted INTEGER NOT NULL CHECK (exhausted IN (0, 1)),
    updated_at_unix_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, limit_window)
);
DROP TRIGGER IF EXISTS agent_chat_conversation_projection_recency;
CREATE TRIGGER agent_chat_conversation_projection_recency
AFTER INSERT ON agent_chat_projection_events
WHEN substr(NEW.source_event_id, 1, 14) <> 'summary:state:'
BEGIN
    UPDATE agent_chat_conversations
    SET updated_at_unix_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE conversation_id = NEW.conversation_id;
END;
CREATE TRIGGER agent_chat_conversation_state_changed
AFTER UPDATE ON agent_chat_conversation_states
WHEN (OLD.pinned_at_unix_ms, OLD.archived_at_unix_ms, OLD.settled_at_unix_ms, OLD.snoozed_until_unix_ms, OLD.resume_at_reset, OLD.resume_at_unix_ms, OLD.marked_unread = 1 OR OLD.completed_cursor > OLD.visited_cursor)
    IS NOT (NEW.pinned_at_unix_ms, NEW.archived_at_unix_ms, NEW.settled_at_unix_ms, NEW.snoozed_until_unix_ms, NEW.resume_at_reset, NEW.resume_at_unix_ms, NEW.marked_unread = 1 OR NEW.completed_cursor > NEW.visited_cursor)
BEGIN
    INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload)
    VALUES (
        NEW.conversation_id,
        'summary:state:' || (SELECT COALESCE(MAX(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'agent_chat_projection_events'),
        'summary',
        json_object('runId', (SELECT r.run_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = NEW.conversation_id ORDER BY r.rowid DESC LIMIT 1))
    );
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
