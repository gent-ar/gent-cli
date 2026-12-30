use gent_ports::LedgerError;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatFileCheckpoint, AgentChatRunId,
};
use rusqlite::{Connection, OptionalExtension, Row};

use super::super::super::queries::storage_error;
use super::commands::last_command_after;

const COLUMNS: &str = "checkpoint_id, conversation_id, run_id, turn_id, boundary, message_ordinal, created_at_unix_ms, edit_position IS NOT NULL, changed_files_json, changed_files_truncated, before_restore, event_position";

pub(super) fn list(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Vec<AgentChatFileCheckpoint>, LedgerError> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT {COLUMNS} FROM agent_chat_file_checkpoints WHERE conversation_id = ?1 ORDER BY created_at_unix_ms DESC, rowid DESC"
        ))
        .map_err(storage_error)?;
    let listed = statement
        .query_map([conversation_id], |row| {
            Ok((decode(row)?, row.get::<_, Option<i64>>(11)?))
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    let last_command = match listed.iter().filter_map(|(_, position)| *position).min() {
        Some(oldest) => last_command_after(connection, conversation_id, oldest)?,
        None => None,
    };
    Ok(listed
        .into_iter()
        .map(|(checkpoint, position)| AgentChatFileCheckpoint {
            commands_ran_since: position.is_some() && last_command > position,
            ..checkpoint
        })
        .collect())
}

pub(super) fn find(
    connection: &Connection,
    checkpoint_id: &str,
) -> Result<Option<AgentChatFileCheckpoint>, LedgerError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1"),
            [checkpoint_id],
            decode,
        )
        .optional()
        .map_err(storage_error)
}

fn decode(row: &Row<'_>) -> rusqlite::Result<AgentChatFileCheckpoint> {
    let boundary = match row.get::<_, String>(4)?.as_str() {
        _ if row.get(10)? => AgentChatCheckpointBoundary::BeforeRestore,
        "turnStart" => AgentChatCheckpointBoundary::TurnStart,
        _ => AgentChatCheckpointBoundary::TurnEnd,
    };
    let changed_files = serde_json::from_str(&row.get::<_, String>(8)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(AgentChatFileCheckpoint {
        checkpoint_id: row.get(0)?,
        conversation_id: AgentChatConversationId(row.get(1)?),
        run_id: AgentChatRunId(row.get(2)?),
        turn_id: row.get(3)?,
        boundary,
        message_ordinal: row.get(5)?,
        created_at_unix_ms: row.get(6)?,
        files_available: row.get(7)?,
        changed_files,
        changed_files_truncated: row.get(9)?,
        commands_ran_since: false,
    })
}
