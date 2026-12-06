use gent_ports::LedgerError;
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, DurableTurnPhase, HostEpoch,
    MAX_CONVERSATION_MESSAGE_PREVIEW_BYTES, bounded_excerpt,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::conversation_link_ledger::publish;
use super::queries::storage_error;
use super::tool_settlement::Placement;
use super::transcript_settlement::last_assistant_text;

const PARENT: &str = "SELECT l.parent_conversation_id, l.created_run_id, l.created_turn_id FROM agent_chat_conversation_links l JOIN runs r ON r.run_id = l.created_run_id AND r.conversation_id = l.parent_conversation_id WHERE l.child_conversation_id = ?1";
pub(super) const REPORTED: &str = "SELECT cursor, json_extract(payload, '$.activity.phase'), json_extract(payload, '$.activity.excerpt') FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'linkedConversationState' AND json_extract(payload, '$.activity.childConversationId') = ?2 ORDER BY cursor DESC LIMIT 1";
const RECENCY: &str =
    "SELECT updated_at_unix_ms FROM agent_chat_conversations WHERE conversation_id = ?1";
const RESTORE_RECENCY: &str =
    "UPDATE agent_chat_conversations SET updated_at_unix_ms = ?2 WHERE conversation_id = ?1";

pub(super) fn report(
    connection: &Connection,
    child_conversation_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let Some((parent, run_id, turn_id)) = connection
        .query_row(PARENT, [child_conversation_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .optional()
        .map_err(storage_error)?
    else {
        return Ok(());
    };
    let phase = super::liveness::turn_phase("t");
    let Some(phase) = connection
        .query_row(
            &format!("SELECT {phase} FROM turns t WHERE t.conversation_id = ?1 ORDER BY {phase} NOT IN ('completed', 'interrupted', 'cancelled', 'failed') DESC, t.rowid DESC LIMIT 1"),
            [child_conversation_id],
            |row| super::conversations::decode_phase(&row.get::<_, String>(0)?),
        )
        .optional()
        .map_err(storage_error)?
    else {
        return Ok(());
    };
    let excerpt = last_assistant_text(connection, child_conversation_id)?
        .map(|text| bounded_excerpt(text.trim(), MAX_CONVERSATION_MESSAGE_PREVIEW_BYTES))
        .filter(|text| !text.is_empty());
    let reported = connection
        .query_row(REPORTED, [&parent, child_conversation_id], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .optional()
        .map_err(storage_error)?;
    if reported
        .as_ref()
        .is_some_and(|(_, last_phase, last_excerpt)| {
            *last_phase == phase_name(phase) && *last_excerpt == excerpt
        })
    {
        return Ok(());
    }
    let recency = connection
        .query_row(RECENCY, [&parent], |row| row.get::<_, i64>(0))
        .map_err(storage_error)?;
    publish(
        connection,
        &ConversationActivityFact::LinkedConversationState {
            scope: ConversationActivityScope {
                conversation_id: parent.clone(),
                run_id,
                turn_id,
                host_epoch,
                cursor: 0,
            },
            child_conversation_id: child_conversation_id.to_owned(),
            phase,
            excerpt,
        },
        &format!(
            "state:{child_conversation_id}:{}",
            reported.map_or(0, |(cursor, _, _)| cursor)
        ),
        Placement::OutsideTurnWindow,
    )?;
    connection
        .execute(RESTORE_RECENCY, params![parent, recency])
        .map(|_| ())
        .map_err(storage_error)
}

const fn phase_name(phase: DurableTurnPhase) -> &'static str {
    match phase {
        DurableTurnPhase::Active => "active",
        DurableTurnPhase::WaitingPermission => "waitingPermission",
        DurableTurnPhase::WaitingQuestion => "waitingQuestion",
        DurableTurnPhase::Completed => "completed",
        DurableTurnPhase::Interrupted => "interrupted",
        DurableTurnPhase::Cancelled => "cancelled",
        DurableTurnPhase::Failed => "failed",
    }
}
