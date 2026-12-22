use gent_ports::LedgerError;
use gent_types::{
    NormalizedSessionBatch, NormalizedSessionBatchResult, NormalizedTranscriptAppend,
};
use rusqlite::{OptionalExtension, Transaction, params};

use super::{
    normalized_session_activity,
    normalized_session_ledger::{append_transcript, reject_source_collisions, require_owner},
    queries::{find_event, storage_error},
};

const RECORDED_PARTIAL: &str = "SELECT cursor, conversation_id = ?2 AND turn_id = ?3 AND run_id = ?4 AND kind = ?5 AND text = ?6 AND is_partial = 1 FROM agent_chat_transcript_events WHERE event_id = ?1";

pub(super) fn append(
    transaction: &Transaction<'_>,
    batch: &NormalizedSessionBatch,
) -> Result<NormalizedSessionBatchResult, LedgerError> {
    if let Some(result) = existing(transaction, batch)? {
        return Ok(result);
    }
    require_owner(transaction, batch)?;
    reject_source_collisions(transaction, batch)?;
    Ok(NormalizedSessionBatchResult {
        lifecycle_cursor: None,
        transcript_cursor: append_transcript(transaction, batch)?,
        activity_cursor: normalized_session_activity::append(transaction, batch)?,
    })
}

fn existing(
    transaction: &Transaction<'_>,
    batch: &NormalizedSessionBatch,
) -> Result<Option<NormalizedSessionBatchResult>, LedgerError> {
    let transcript = batch
        .transcript
        .as_ref()
        .map(|item| recorded_partial(transaction, batch, item))
        .transpose()?
        .flatten();
    let activity = batch
        .activity_event_id
        .as_deref()
        .map(|id| find_event(transaction, id))
        .transpose()?
        .flatten()
        .map(|event| event.cursor);
    if transcript.is_none() && activity.is_none() {
        return Ok(None);
    }
    if transcript.is_some() != batch.transcript.is_some()
        || activity.is_some() != batch.activity_event_id.is_some()
    {
        return Err(conflict());
    }
    Ok(Some(NormalizedSessionBatchResult {
        lifecycle_cursor: None,
        transcript_cursor: transcript,
        activity_cursor: activity,
    }))
}

fn recorded_partial(
    transaction: &Transaction<'_>,
    batch: &NormalizedSessionBatch,
    item: &NormalizedTranscriptAppend,
) -> Result<Option<u64>, LedgerError> {
    let recorded = transaction
        .query_row(
            RECORDED_PARTIAL,
            params![
                item.event_id,
                batch.conversation_id,
                item.turn_id,
                item.run_id,
                super::transcript_ledger::kind(item.kind),
                item.text
            ],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(storage_error)?;
    match recorded {
        Some((_, false)) => Err(conflict()),
        recorded => Ok(recorded.map(|(cursor, _)| cursor)),
    }
}

fn conflict() -> LedgerError {
    LedgerError::Invariant(
        "normalized session source retry conflicts with durable ownership".into(),
    )
}

#[cfg(test)]
#[path = "stream_fragments_tests.rs"]
mod tests;
