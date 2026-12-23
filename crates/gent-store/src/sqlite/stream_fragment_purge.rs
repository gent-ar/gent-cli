use std::time::Duration;

use gent_ports::LedgerError;
use gent_types::NormalizedSessionLifecycle;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{SqliteLedger, queries::storage_error, transcript_settlement::SUPERSEDED_PARTIAL};

const STEP_ROWS: u64 = 128;
const PAUSE: Duration = Duration::from_millis(20);
const BUSY_PAUSE: Duration = Duration::from_secs(1);
const PROGRESS: &str = "SELECT events_after, events_through, transcripts_after, transcripts_through FROM stream_fragment_purge WHERE singleton = 1";
const LIFECYCLE_WINDOW: &str = "SELECT e.event_id, json_extract(e.payload, '$.lifecycle'), b.activity_event_id IS NOT NULL FROM events e LEFT JOIN normalized_session_batches b ON b.lifecycle_event_id = e.event_id WHERE e.cursor > ?1 AND e.cursor <= ?2 AND +e.kind = 'normalizedSessionLifecycle'";
const DROP_LIFECYCLE: [&str; 4] = [
    "DELETE FROM agent_chat_projection_events WHERE source_event_id IN (SELECT 'lifecycle:' || value FROM json_each(?1))",
    "DELETE FROM normalized_session_batches WHERE lifecycle_event_id IN (SELECT value FROM json_each(?1))",
    "DELETE FROM run_lifecycle_facts WHERE event_id IN (SELECT value FROM json_each(?1))",
    "DELETE FROM events WHERE event_id IN (SELECT value FROM json_each(?1))",
];
const DROP_TRANSCRIPT: [&str; 2] = [
    "DELETE FROM agent_chat_projection_events WHERE source_event_id IN (SELECT 'transcript:' || value FROM json_each(?1))",
    "DELETE FROM agent_chat_transcript_events WHERE event_id IN (SELECT value FROM json_each(?1))",
];

struct Progress {
    events_after: u64,
    events_through: u64,
    transcripts_after: u64,
    transcripts_through: u64,
}

impl SqliteLedger {
    pub fn purge_stream_fragments_in_background(&self) {
        let ledger = self.clone();
        std::thread::spawn(move || {
            loop {
                match ledger.purge_stream_fragments() {
                    Ok(true) => std::thread::sleep(PAUSE),
                    Ok(false) => return,
                    Err(LedgerError::Busy(_)) => std::thread::sleep(BUSY_PAUSE),
                    Err(error) => {
                        eprintln!("stream fragment purge stopped: {error}");
                        return;
                    }
                }
            }
        });
    }

    pub fn purge_stream_fragments(&self) -> Result<bool, LedgerError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|error| LedgerError::Storage(error.to_string()))?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let Some(progress) = transaction
            .query_row(PROGRESS, [], |row| {
                Ok(Progress {
                    events_after: row.get(0)?,
                    events_through: row.get(1)?,
                    transcripts_after: row.get(2)?,
                    transcripts_through: row.get(3)?,
                })
            })
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(false);
        };
        if progress.events_after < progress.events_through {
            let through = (progress.events_after + STEP_ROWS).min(progress.events_through);
            let ids = lifecycle_fragments(&transaction, progress.events_after, through)?;
            drop_rows(&transaction, &DROP_LIFECYCLE, &ids)?;
            advance(&transaction, "events_after", through)?;
        } else if progress.transcripts_after < progress.transcripts_through {
            let through =
                (progress.transcripts_after + STEP_ROWS).min(progress.transcripts_through);
            let ids = superseded_partials(&transaction, progress.transcripts_after, through)?;
            drop_rows(&transaction, &DROP_TRANSCRIPT, &ids)?;
            advance(&transaction, "transcripts_after", through)?;
        } else {
            transaction
                .execute("DELETE FROM stream_fragment_purge", [])
                .map_err(storage_error)?;
        }
        transaction.commit().map_err(storage_error)?;
        Ok(true)
    }
}

fn lifecycle_fragments(
    transaction: &Transaction<'_>,
    after: u64,
    through: u64,
) -> Result<Vec<String>, LedgerError> {
    let mut statement = transaction
        .prepare_cached(LIFECYCLE_WINDOW)
        .map_err(storage_error)?;
    let rows = statement
        .query_map(params![after, through], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })
        .map_err(storage_error)?;
    let mut ids = Vec::new();
    for row in rows {
        let (event_id, lifecycle, recorded_activity) = row.map_err(storage_error)?;
        let recorded_elsewhere = serde_json::from_str::<NormalizedSessionLifecycle>(&lifecycle)
            .is_ok_and(|lifecycle| lifecycle.stream_fragment_recorded_elsewhere(recorded_activity));
        if recorded_elsewhere {
            ids.push(event_id);
        }
    }
    Ok(ids)
}

fn partials_window() -> String {
    format!(
        "SELECT e.event_id FROM agent_chat_transcript_events e WHERE e.rowid > ?1 AND e.rowid <= ?2 AND {SUPERSEDED_PARTIAL}"
    )
}

fn superseded_partials(
    transaction: &Transaction<'_>,
    after: u64,
    through: u64,
) -> Result<Vec<String>, LedgerError> {
    let mut statement = transaction
        .prepare_cached(&partials_window())
        .map_err(storage_error)?;
    statement
        .query_map(params![after, through], |row| row.get::<_, String>(0))
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn drop_rows(
    transaction: &Transaction<'_>,
    statements: &[&str],
    ids: &[String],
) -> Result<(), LedgerError> {
    if ids.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(ids).map_err(storage_error)?;
    for statement in statements {
        transaction
            .execute(statement, [&ids])
            .map_err(storage_error)?;
    }
    Ok(())
}

fn advance(transaction: &Transaction<'_>, column: &str, through: u64) -> Result<(), LedgerError> {
    transaction
        .execute(
            &format!("UPDATE stream_fragment_purge SET {column} = ?1 WHERE singleton = 1"),
            [through],
        )
        .map(|_| ())
        .map_err(storage_error)
}

#[cfg(test)]
#[path = "stream_fragment_purge_tests.rs"]
mod tests;
