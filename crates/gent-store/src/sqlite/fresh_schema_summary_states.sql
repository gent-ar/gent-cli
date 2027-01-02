CREATE INDEX IF NOT EXISTS agent_chat_projection_events_summaries ON agent_chat_projection_events (cursor, conversation_id) WHERE kind = 'summary';
DROP VIEW IF EXISTS agent_chat_summary_states;
CREATE VIEW agent_chat_summary_states AS SELECT conversation_id FROM agent_chat_conversations;
CREATE TRIGGER agent_chat_summary_state_appended
INSTEAD OF INSERT ON agent_chat_summary_states
WHEN EXISTS (SELECT 1 FROM agent_chat_conversations WHERE conversation_id = NEW.conversation_id)
BEGIN
    INSERT OR IGNORE INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload)
    VALUES (
        NEW.conversation_id,
        'summary:state:' || NEW.conversation_id || ':' || (SELECT COALESCE(MAX(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'agent_chat_projection_events'),
        'summary',
        json_object('runId', (SELECT r.run_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = NEW.conversation_id ORDER BY r.rowid DESC LIMIT 1))
    );
END;
DROP TRIGGER IF EXISTS agent_chat_conversation_created;
CREATE TRIGGER agent_chat_conversation_created
AFTER INSERT ON agent_chat_conversations
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_conversation_state_changed;
CREATE TRIGGER agent_chat_conversation_state_changed
AFTER UPDATE ON agent_chat_conversation_states
WHEN (OLD.pinned_at_unix_ms, OLD.archived_at_unix_ms, OLD.settled_at_unix_ms, OLD.snoozed_until_unix_ms, OLD.resume_at_reset, OLD.resume_at_unix_ms, OLD.marked_unread = 1 OR OLD.completed_cursor > OLD.visited_cursor)
    IS NOT (NEW.pinned_at_unix_ms, NEW.archived_at_unix_ms, NEW.settled_at_unix_ms, NEW.snoozed_until_unix_ms, NEW.resume_at_reset, NEW.resume_at_unix_ms, NEW.marked_unread = 1 OR NEW.completed_cursor > NEW.visited_cursor)
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_begun;
CREATE TRIGGER agent_chat_live_turn_begun
AFTER INSERT ON turns
WHEN NEW.host_epoch IS NOT NULL OR NEW.phase NOT IN ('completed', 'interrupted', 'cancelled', 'failed')
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_changed;
CREATE TRIGGER agent_chat_live_turn_changed
AFTER UPDATE OF phase, host_epoch, run_id ON turns
WHEN (OLD.phase, OLD.host_epoch, OLD.run_id) IS NOT (NEW.phase, NEW.host_epoch, NEW.run_id)
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_dispatched;
CREATE TRIGGER agent_chat_live_turn_dispatched
AFTER UPDATE OF state ON agent_chat_prompt_dispatches
WHEN (OLD.state IN ('awaiting_readiness', 'pending')) <> (NEW.state IN ('awaiting_readiness', 'pending'))
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) SELECT conversation_id FROM conversation_messages WHERE message_id = NEW.message_id;
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_steer_changed;
CREATE TRIGGER agent_chat_live_turn_steer_changed
AFTER UPDATE OF state ON agent_chat_steer_targets
WHEN OLD.state <> NEW.state
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) SELECT conversation_id FROM conversation_messages WHERE message_id = NEW.message_id;
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_steer_released;
CREATE TRIGGER agent_chat_live_turn_steer_released
AFTER DELETE ON agent_chat_steer_targets
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) SELECT conversation_id FROM conversation_messages WHERE message_id = OLD.message_id;
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_request_opened;
CREATE TRIGGER agent_chat_live_turn_request_opened
AFTER INSERT ON pending_provider_permissions
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_request_closed;
CREATE TRIGGER agent_chat_live_turn_request_closed
AFTER DELETE ON pending_provider_permissions
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (OLD.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_live_turn_compaction_changed;
CREATE TRIGGER agent_chat_live_turn_compaction_changed
AFTER INSERT ON conversation_activity_facts
WHEN json_extract(NEW.payload, '$.type') = 'rootPhase'
    AND (json_extract(NEW.payload, '$.phase') = 'compacting') IS NOT (
        SELECT json_extract(f.payload, '$.phase') = 'compacting' FROM conversation_activity_facts f
        WHERE f.conversation_id = NEW.conversation_id AND f.run_id = NEW.run_id
          AND json_extract(f.payload, '$.turnId') = json_extract(NEW.payload, '$.turnId')
          AND json_extract(f.payload, '$.type') = 'rootPhase' AND f.cursor < NEW.cursor
        ORDER BY f.cursor DESC LIMIT 1
    )
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_answer_after_turn;
CREATE TRIGGER agent_chat_answer_after_turn
AFTER INSERT ON agent_chat_transcript_events
WHEN NEW.kind = 'assistantMessage' AND EXISTS (SELECT 1 FROM turns WHERE turn_id = NEW.turn_id AND phase = 'completed' AND host_epoch IS NOT NULL)
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_background_work_changed;
CREATE TRIGGER agent_chat_background_work_changed
AFTER INSERT ON conversation_activity_facts
WHEN json_extract(NEW.payload, '$.type') IN ('subagentStarted', 'userCommand')
    OR json_extract(NEW.payload, '$.type') = 'workPhase'
        AND json_extract(NEW.payload, '$.kind') = 'subagent'
        AND json_extract(NEW.payload, '$.phase') IN ('done', 'failed', 'interrupted')
    OR json_extract(NEW.payload, '$.type') = 'toolActivity' AND (
        json_extract(NEW.payload, '$.activity.phase') = 'background'
        OR EXISTS (
            SELECT 1 FROM conversation_activity_facts f
            WHERE f.conversation_id = NEW.conversation_id AND f.cursor < NEW.cursor
              AND json_extract(f.payload, '$.type') = 'toolActivity'
              AND json_extract(f.payload, '$.activity.toolUseId') = json_extract(NEW.payload, '$.activity.toolUseId')
              AND json_extract(f.payload, '$.activity.phase') = 'background'
        )
    )
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.conversation_id);
END;
