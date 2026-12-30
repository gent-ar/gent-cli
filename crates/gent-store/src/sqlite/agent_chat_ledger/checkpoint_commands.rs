use gent_ports::LedgerError;
use gent_types::ToolActivity;
use rusqlite::{Connection, OptionalExtension, params};

use super::super::super::SqliteLedger;
use super::super::super::queries::storage_error;

const LAST_COMMAND: &str = "SELECT cursor FROM agent_chat_projection_events INDEXED BY agent_chat_projection_events_by_activity_type WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'toolActivity' AND cursor > ?2 AND lower(json_extract(payload, '$.activity.activity.toolName')) IN (SELECT value FROM json_each(?3)) ORDER BY cursor DESC LIMIT 1";

impl SqliteLedger {
    pub fn commands_ran_since(&self, checkpoint_id: &str) -> Result<bool, LedgerError> {
        let connection = self.read()?;
        let saved = connection
            .query_row(
                "SELECT conversation_id, event_position FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1 AND event_position IS NOT NULL",
                [checkpoint_id],
                |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let Some((conversation_id, position)) = saved else {
            return Ok(false);
        };
        last_command_after(&connection, &conversation_id, position).map(|found| found.is_some())
    }
}

pub(super) fn last_command_after(
    connection: &Connection,
    conversation_id: &str,
    position: i64,
) -> Result<Option<i64>, LedgerError> {
    let tools = serde_json::to_string(&ToolActivity::COMMAND_TOOLS).map_err(storage_error)?;
    connection
        .prepare_cached(LAST_COMMAND)
        .and_then(|mut statement| {
            statement
                .query_row(params![conversation_id, position, tools], |row| row.get(0))
                .optional()
        })
        .map_err(storage_error)
}
