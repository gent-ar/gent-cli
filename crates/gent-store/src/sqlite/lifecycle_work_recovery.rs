use gent_ports::LedgerError;
use gent_types::{
    Event, HostEpoch, NormalizedProviderEvent, NormalizedSessionLifecycle, ReceiptId,
    RunLifecycleFact, WorkPhase,
};
use rusqlite::Transaction;

use super::queries::{self, storage_error};
use super::run_live_status::{WorkKind, work_left_open_before};

const CHAT_RUNS: &str = "SELECT r.run_id, r.conversation_id FROM runs r JOIN agent_chat_conversations c ON c.conversation_id = r.conversation_id ORDER BY r.rowid";

pub(super) fn end_before_epoch(
    transaction: &Transaction<'_>,
    host_epoch: HostEpoch,
    after_cursor: u64,
) -> Result<(), LedgerError> {
    let runs = transaction
        .prepare_cached(CHAT_RUNS)
        .map_err(storage_error)?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    for (run_id, conversation_id) in runs {
        for (kind, work_id) in
            work_left_open_before(transaction, &run_id, after_cursor, host_epoch)?
        {
            let (label, event) = match kind {
                WorkKind::Child => (
                    "child",
                    NormalizedProviderEvent::ChildTerminal {
                        child_id: work_id.clone(),
                        phase: WorkPhase::Interrupted,
                    },
                ),
                WorkKind::Command => (
                    "command",
                    NormalizedProviderEvent::CommandTerminal {
                        command_id: work_id.clone(),
                        phase: WorkPhase::Interrupted,
                    },
                ),
            };
            let lifecycle = NormalizedSessionLifecycle::Event { event };
            let event = queries::append_event(
                transaction,
                &Event {
                    cursor: 0,
                    event_id: format!(
                        "gentd-restarted:{}:{label}:{run_id}:{work_id}",
                        host_epoch.0
                    ),
                    receipt_id: ReceiptId(format!("gentdRestarted:{}", host_epoch.0)),
                    host_epoch,
                    kind: "normalizedSessionLifecycle".into(),
                    payload: serde_json::json!({
                        "conversationId": conversation_id,
                        "runId": run_id,
                        "lifecycle": lifecycle,
                    }),
                },
            )?;
            super::run_lifecycle_facts::append_in_transaction(
                transaction,
                &RunLifecycleFact {
                    run_id: run_id.clone(),
                    event_id: event.event_id,
                    host_epoch,
                    cursor: event.cursor,
                    lifecycle,
                },
            )?;
        }
    }
    Ok(())
}
