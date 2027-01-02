use gent_ports::LedgerError;
use gent_types::{DurableTurnPhase, HostEpoch, TurnTerminalCause};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::helpers::valid_owner;
use super::{SqliteLedger, require_open};
use crate::sqlite::{queries, turn_terminal};

pub(super) fn interrupt_for_storage(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    valid_owner(coordinator_id)?;
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(queries::storage_error)?;
    require_open(&transaction, host_epoch)?;
    let unstarted = transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'pending', coordinator_id = NULL, host_epoch = NULL WHERE message_id = ?1 AND coordinator_id = ?2 AND host_epoch = ?3 AND state = 'claimed'",
            params![message_id, coordinator_id, host_epoch.0],
        )
        .map_err(queries::storage_error)?;
    if unstarted == 1 {
        super::helpers::finish_pending_transition(&transaction, message_id, host_epoch, false)?;
        return transaction.commit().map_err(queries::storage_error);
    }
    let joined = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_steer_targets s JOIN agent_chat_prompt_dispatches d ON d.message_id = s.message_id WHERE s.message_id = ?1 AND s.state = 'claimed' AND d.state = 'launching' AND d.coordinator_id = ?2 AND d.host_epoch = ?3)",
            params![message_id, coordinator_id, host_epoch.0],
            |row| row.get::<_, bool>(0),
        )
        .map_err(queries::storage_error)?;
    if joined && super::steer_cut::ended_with_its_turn(&transaction, message_id, host_epoch)? {
        return transaction.commit().map_err(queries::storage_error);
    }
    let changed = transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'settled' WHERE message_id = ?1 AND coordinator_id = ?2 AND host_epoch = ?3 AND state IN ('launching', 'started', 'unprovable')",
            params![message_id, coordinator_id, host_epoch.0],
        )
        .map_err(queries::storage_error)?;
    if changed == 0 {
        return Ok(());
    }
    let turn_id = turn_of(&transaction, message_id)?;
    if turn_terminal::settle_cut_by(
        &transaction,
        &turn_id,
        host_epoch,
        DurableTurnPhase::Interrupted,
        TurnTerminalCause::StorageFull,
    )? && transaction
        .query_row(
            "SELECT phase = 'interrupted' FROM turns WHERE turn_id = ?1",
            [&turn_id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(queries::storage_error)?
    {
        turn_terminal::append_failure_notice(
            &transaction,
            &turn_id,
            &format!("storage-full:{message_id}"),
            LedgerError::STORAGE_FULL_MESSAGE,
        )?;
    }
    transaction.commit().map_err(queries::storage_error)
}

pub(super) fn interrupt_unstarted(
    ledger: &SqliteLedger,
    run_id: &str,
    turn_id: Option<&str>,
    host_epoch: HostEpoch,
) -> Result<bool, LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(queries::storage_error)?;
    require_open(&transaction, host_epoch)?;
    let waiting = transaction
        .query_row(
            &format!("SELECT d.message_id, m.turn_id FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id JOIN agent_chat_prompt_receipts p ON p.message_id = d.message_id WHERE m.run_id = ?1 AND (?2 IS NULL OR m.turn_id = ?2) AND ((d.state IN {} AND {} = 'pending' AND p.disposition = 'send') OR (d.state = 'claimed' AND d.host_epoch = ?3)) ORDER BY d.state = 'claimed' AND d.host_epoch = ?3 DESC, d.created_rowid LIMIT 1",
                crate::sqlite::liveness::MAY_READ_PENDING,
                crate::sqlite::liveness::dispatch_state("d")
            ),
            params![run_id, turn_id, host_epoch.0],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(queries::storage_error)?;
    let Some((message_id, turn_id)) = waiting else {
        return Ok(false);
    };
    transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'settled', coordinator_id = NULL, host_epoch = NULL WHERE message_id = ?1",
            [&message_id],
        )
        .map_err(queries::storage_error)?;
    let interrupted = turn_terminal::settle(
        &transaction,
        &turn_id,
        host_epoch,
        DurableTurnPhase::Interrupted,
    )?;
    transaction.commit().map_err(queries::storage_error)?;
    Ok(interrupted)
}

pub(super) fn settle(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
    phase: DurableTurnPhase,
) -> Result<(), LedgerError> {
    valid_owner(coordinator_id)?;
    if message_id.trim().is_empty() || !phase.is_terminal() {
        return Err(LedgerError::Invariant(
            "agent chat terminal settlement is invalid".into(),
        ));
    }
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(queries::storage_error)?;
    require_open(&transaction, host_epoch)?;
    let turn_id = turn_of(&transaction, message_id)?;
    let changed = transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'settled' WHERE message_id = ?1 AND state = 'started' AND coordinator_id = ?2 AND host_epoch = ?3",
            params![message_id, coordinator_id, host_epoch.0],
        )
        .map_err(queries::storage_error)?;
    if changed != 1 {
        return Err(LedgerError::Invariant(
            "agent chat dispatch is not owned by this coordinator".into(),
        ));
    }
    if !turn_terminal::settle(&transaction, &turn_id, host_epoch, phase)? {
        return Err(LedgerError::Invariant(
            "agent chat terminal turn is not active".into(),
        ));
    }
    transaction.commit().map_err(queries::storage_error)
}

pub(super) fn turn_of(
    transaction: &rusqlite::Transaction<'_>,
    message_id: &str,
) -> Result<String, LedgerError> {
    transaction
        .query_row(
            "SELECT turn_id FROM conversation_messages WHERE message_id = ?1",
            params![message_id],
            |row| row.get(0),
        )
        .map_err(queries::storage_error)
}

pub(super) fn abandon_unprovable(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    valid_owner(coordinator_id)?;
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(queries::storage_error)?;
    require_open(&transaction, host_epoch)?;
    let changed = transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'unprovable' WHERE message_id = ?1 AND state = 'launching' AND coordinator_id = ?2 AND host_epoch = ?3",
            params![message_id, coordinator_id, host_epoch.0],
        )
        .map_err(queries::storage_error)?;
    if changed != 1 {
        return Err(LedgerError::Invariant(
            "agent chat dispatch is not owned by this coordinator".into(),
        ));
    }
    let turn_id = turn_of(&transaction, message_id)?;
    if !turn_terminal::settle(&transaction, &turn_id, host_epoch, DurableTurnPhase::Failed)? {
        return Err(LedgerError::Invariant(
            "agent chat unprovable turn is not active".into(),
        ));
    }
    transaction.commit().map_err(queries::storage_error)
}
