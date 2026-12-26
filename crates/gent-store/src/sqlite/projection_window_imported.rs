use gent_ports::LedgerError;
use gent_types::{ConversationTurnCursor, IMPORTED_TURN_PREFIX, MAX_TURN_CURSOR_PAGE};
use rusqlite::{Connection, params};

use super::storage_error;

const IMPORTED_QUESTIONS: &str = "SELECT cursor, json_extract(payload, '$.cursor') FROM agent_chat_projection_events WHERE conversation_id = ?1 AND json_extract(payload, '$.turnId') = ?2 AND cursor < ?3 AND cursor > ?4 AND json_extract(payload, '$.kind') = 'userMessage' ORDER BY cursor DESC LIMIT ?5";

pub(super) fn questions(
    connection: &Connection,
    conversation_id: &str,
    turn: &ConversationTurnCursor,
    before: i64,
) -> Result<Vec<ConversationTurnCursor>, LedgerError> {
    if !turn.turn_id.starts_with(IMPORTED_TURN_PREFIX) {
        return Ok(Vec::new());
    }
    let mut statement = connection
        .prepare_cached(IMPORTED_QUESTIONS)
        .map_err(storage_error)?;
    statement
        .query_map(
            params![
                conversation_id,
                turn.turn_id,
                before,
                turn.first_projection_cursor,
                MAX_TURN_CURSOR_PAGE
            ],
            |row| {
                Ok(ConversationTurnCursor {
                    turn_id: turn.turn_id.clone(),
                    run_id: turn.run_id.clone(),
                    first_projection_cursor: row.get(0)?,
                    first_transcript_cursor: row.get(1)?,
                    first_activity_cursor: None,
                })
            },
        )
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)
}

#[cfg(test)]
#[path = "projection_window_imported_tests.rs"]
mod tests;
