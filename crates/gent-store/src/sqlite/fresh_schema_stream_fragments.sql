CREATE TRIGGER IF NOT EXISTS agent_chat_transcript_final_drops_superseded_partials
AFTER INSERT ON agent_chat_transcript_events
WHEN NEW.is_partial = 0
BEGIN
    DELETE FROM agent_chat_projection_events WHERE source_event_id IN (
        SELECT 'transcript:' || event_id FROM agent_chat_transcript_events
        WHERE turn_id = NEW.turn_id AND kind = NEW.kind AND is_partial = 1 AND cursor < NEW.cursor
    );
    DELETE FROM agent_chat_transcript_events
    WHERE turn_id = NEW.turn_id AND kind = NEW.kind AND is_partial = 1 AND cursor < NEW.cursor;
END;
CREATE TABLE IF NOT EXISTS stream_fragment_purge (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    events_after INTEGER NOT NULL,
    events_through INTEGER NOT NULL,
    transcripts_after INTEGER NOT NULL,
    transcripts_through INTEGER NOT NULL
);
