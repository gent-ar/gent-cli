use crate::sqlite::hidden_turns::visible_turn;

macro_rules! user_started {
    () => {
        "e.kind = 'userMessage' AND COALESCE(json_extract(e.origin_json, '$.kind'), 'user') = 'user' AND COALESCE(json_extract(e.origin_json, '$.clientRequestId'), '') NOT LIKE 'linked-%'"
    };
}

macro_rules! after {
    ($kind:expr) => {
        concat!(
            "FROM agent_chat_transcript_events e WHERE e.conversation_id = ?1 AND e.cursor > ?2 AND e.is_partial = 0 AND ",
            $kind,
            " AND ",
            visible_turn!("e.turn_id")
        )
    };
}

pub(super) const USER_TURNS: &str =
    concat!("SELECT COUNT(DISTINCT e.turn_id) ", after!(user_started!()));
pub(super) const USER_MESSAGES: &str = concat!(
    "SELECT e.cursor, e.turn_id, e.text ",
    after!(user_started!()),
    " ORDER BY e.cursor DESC LIMIT ?3"
);
pub(super) const ASSISTANT_MESSAGES: &str = concat!(
    "SELECT e.cursor, e.turn_id, e.text ",
    after!("e.kind = 'assistantMessage'"),
    " ORDER BY e.cursor DESC LIMIT ?3"
);
pub(super) const COMPLETED_RUN: &str = concat!(
    "SELECT t.run_id, s.provider, s.model, s.effort, s.mode FROM turns t JOIN agent_chat_run_selections s ON s.run_id = t.run_id WHERE t.conversation_id = ?1 AND t.turn_id = ?2 AND ",
    visible_turn!("t.turn_id"),
    " AND NOT EXISTS (SELECT 1 FROM agent_chat_temporary_conversations x WHERE x.conversation_id = ?1) AND EXISTS (SELECT 1 FROM agent_chat_transcript_events e WHERE e.turn_id = t.turn_id AND ",
    user_started!(),
    ")"
);
pub(super) const FILES: &str = "
    SELECT COUNT(path) FROM (
        SELECT e.path AS path FROM agent_chat_edited_files e INDEXED BY agent_chat_edited_files_by_turn
        WHERE e.conversation_id = ?1 AND e.turn_id IN (SELECT value FROM json_each(?2))
        UNION
        SELECT json_extract(f.payload, '$.activity.input.file_path')
        FROM json_each(?2) asked CROSS JOIN turns t ON t.turn_id = asked.value
        CROSS JOIN conversation_activity_facts f INDEXED BY conversation_activity_facts_by_turn_type
            ON f.conversation_id = ?1 AND f.run_id = t.run_id
            AND json_extract(f.payload, '$.turnId') = asked.value
            AND json_extract(f.payload, '$.type') = 'toolActivity'
        WHERE json_extract(f.payload, '$.activity.toolName') = 'Read'
    )";
pub(super) const DROP_UNDONE_RECAP: &str = "
    UPDATE conversation_artifacts SET status = 'superseded', text = NULL
    WHERE conversation_id = ?1 AND kind = 'recap' AND status = 'completed'
        AND EXISTS (SELECT 1 FROM json_each(source_turn_ids) s JOIN agent_chat_hidden_turns h ON h.turn_id = s.value)";
