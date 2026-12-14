WITH previous AS (
    SELECT p.message_id FROM conversation_message_ordinals current
    JOIN conversation_message_ordinals p ON p.conversation_id = current.conversation_id
    WHERE current.message_id = ?1 AND current.conversation_id = ?2 AND p.ordinal < current.ordinal
    ORDER BY p.ordinal DESC LIMIT 1
), reply AS (
    SELECT e.turn_id, e.cursor, e.event_id, e.text
    FROM agent_chat_transcript_events e
    WHERE e.turn_id = (
        SELECT m.turn_id FROM previous p JOIN conversation_messages m ON m.message_id = p.message_id
        WHERE m.run_id = ?3
    ) AND e.kind = 'assistantMessage' AND e.is_partial = 0
    ORDER BY e.cursor DESC LIMIT 1
)
SELECT event_id, text FROM reply r
WHERE NOT EXISTS (
    SELECT 1 FROM agent_chat_transcript_events e WHERE e.turn_id = r.turn_id
      AND e.kind = 'assistantMessage' AND e.is_partial = 1 AND e.cursor > r.cursor
)
