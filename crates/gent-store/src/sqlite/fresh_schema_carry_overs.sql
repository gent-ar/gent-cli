CREATE TABLE IF NOT EXISTS agent_chat_carry_overs (
    target_conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    source_conversation_id TEXT NOT NULL REFERENCES agent_chat_conversations(conversation_id),
    turn_id TEXT NOT NULL UNIQUE REFERENCES turns(turn_id),
    tasks_json TEXT NOT NULL,
    matched_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_chat_carry_overs_by_source ON agent_chat_carry_overs (source_conversation_id);
DROP VIEW IF EXISTS agent_chat_carry_over_changes;
CREATE VIEW agent_chat_carry_over_changes AS SELECT target_conversation_id AS conversation_id FROM agent_chat_carry_overs;
CREATE TRIGGER agent_chat_carry_over_changed
INSTEAD OF INSERT ON agent_chat_carry_over_changes
BEGIN
    INSERT INTO agent_chat_summary_states (conversation_id)
    SELECT conversation_id FROM (
        WITH RECURSIVE
        above(conversation_id) AS (
            SELECT NEW.conversation_id
            UNION
            SELECT c.source_conversation_id FROM above JOIN agent_chat_carry_overs c ON c.target_conversation_id = above.conversation_id
        ),
        below(conversation_id) AS (
            SELECT NEW.conversation_id
            UNION
            SELECT c.target_conversation_id FROM below JOIN agent_chat_carry_overs c ON c.source_conversation_id = below.conversation_id
        )
        SELECT conversation_id FROM above UNION SELECT conversation_id FROM below
    ) related
    WHERE conversation_id <> NEW.conversation_id
      AND NOT EXISTS (SELECT 1 FROM archived_conversations a WHERE a.conversation_id = related.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_recorded;
CREATE TRIGGER agent_chat_carry_over_recorded
AFTER INSERT ON agent_chat_carry_overs
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) VALUES (NEW.target_conversation_id);
    INSERT INTO agent_chat_summary_states (conversation_id) VALUES (NEW.target_conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_partner_removed;
CREATE TRIGGER agent_chat_carry_over_partner_removed
AFTER INSERT ON archived_conversations
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_partner_titled;
CREATE TRIGGER agent_chat_carry_over_partner_titled
AFTER INSERT ON conversation_artifacts
WHEN NEW.kind = 'title'
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) VALUES (NEW.conversation_id);
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_prompt_hidden;
CREATE TRIGGER agent_chat_carry_over_prompt_hidden
AFTER INSERT ON agent_chat_hidden_turns
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) SELECT target_conversation_id FROM agent_chat_carry_overs WHERE turn_id = NEW.turn_id;
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_prompt_shown;
CREATE TRIGGER agent_chat_carry_over_prompt_shown
AFTER DELETE ON agent_chat_hidden_turns
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) SELECT target_conversation_id FROM agent_chat_carry_overs WHERE turn_id = OLD.turn_id;
END;
DROP TRIGGER IF EXISTS agent_chat_carry_over_prompt_withdrawn;
CREATE TRIGGER agent_chat_carry_over_prompt_withdrawn
AFTER UPDATE OF phase ON turns
WHEN NEW.phase = 'cancelled' AND OLD.phase <> 'cancelled'
BEGIN
    INSERT INTO agent_chat_carry_over_changes (conversation_id) SELECT target_conversation_id FROM agent_chat_carry_overs WHERE turn_id = NEW.turn_id;
END;
