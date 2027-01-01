use std::time::{SystemTime, UNIX_EPOCH};

use gent_ports::LedgerError;
use gent_types::{GoalRecord, HostEpoch};
use rusqlite::{Connection, OptionalExtension, Transaction};

use super::super::queries::storage_error;
use super::{current, update};

pub(in crate::sqlite) fn apply(
    tx: &Transaction<'_>,
    conversation_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(storage_error)?
        .as_secs();
    let Some(goal) = current(tx, conversation_id)? else {
        return Ok(());
    };
    gent_core::followed_up_goal(&goal, now)
        .map_or(Ok(()), |next| update(tx, &goal, &next, host_epoch))
}

pub(in crate::sqlite) fn apply_at_launch(
    tx: &Transaction<'_>,
    message_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    conversation_written_to(tx, message_id, &["user"])?.map_or(Ok(()), |conversation_id| {
        apply(tx, &conversation_id, host_epoch)
    })
}

pub(in crate::sqlite) fn beside_prompt(
    connection: &Connection,
    message_id: &str,
) -> Result<Option<GoalRecord>, LedgerError> {
    let Some(conversation_id) =
        conversation_written_to(connection, message_id, &["user", "usageLimitResume"])?
    else {
        return Ok(None);
    };
    Ok(current(connection, &conversation_id)?.filter(gent_core::goal_concerns_user_prompt))
}

fn conversation_written_to(
    connection: &Connection,
    message_id: &str,
    origins: &[&str],
) -> Result<Option<String>, LedgerError> {
    let prompt = connection
        .query_row(
            "SELECT conversation_id, COALESCE(json_extract(origin_json, '$.kind'), '') FROM agent_chat_transcript_events WHERE event_id = 'user:' || ?1",
            [message_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(storage_error)?;
    Ok(prompt
        .filter(|(_, origin)| origins.contains(&origin.as_str()))
        .map(|(conversation_id, _)| conversation_id))
}
