use super::SqliteLedger;
use super::queries::{host_ingress, storage_error};
use gent_ports::{HostIngress, IngressMode, LedgerError};
use gent_types::HostEpoch;

pub(super) fn require_epoch(command: HostEpoch, active: HostEpoch) -> Result<(), LedgerError> {
    if command == active {
        Ok(())
    } else {
        Err(LedgerError::StaleEpoch { command, active })
    }
}

pub(crate) fn require_open(
    transaction: &rusqlite::Transaction<'_>,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let ingress = host_ingress(transaction)?;
    require_epoch(host_epoch, ingress.epoch)?;
    if ingress.mode == IngressMode::Closed {
        return Err(LedgerError::IngressClosed {
            epoch: ingress.epoch,
        });
    }
    Ok(())
}

pub(super) fn close_ingress(
    ledger: &SqliteLedger,
    epoch: HostEpoch,
) -> Result<HostIngress, LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection.transaction().map_err(storage_error)?;
    let state = host_ingress(&transaction)?;
    require_epoch(epoch, state.epoch)?;
    transaction
        .execute(
            "UPDATE host_state SET ingress = 'closed' WHERE singleton = 1",
            [],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(HostIngress {
        epoch,
        mode: IngressMode::Closed,
    })
}

pub(super) const FENCE: &str = "UPDATE host_state SET epoch = ?1, ingress = 'open', epoch_floor = (SELECT COALESCE(MAX(cursor), 0) FROM events) WHERE singleton = 1";

pub(super) fn report_fenced_work() -> String {
    format!(
        "INSERT INTO agent_chat_summary_states (conversation_id) SELECT conversation_id FROM turns WHERE phase NOT IN {} AND host_epoch = {} UNION SELECT conversation_id FROM conversation_activity_facts INDEXED BY conversation_activity_facts_by_background_start WHERE cursor > (SELECT epoch_floor FROM host_state WHERE singleton = 1) AND (json_extract(payload, '$.type') IN ('subagentStarted', 'userCommand') OR json_extract(payload, '$.activity.phase') = 'background')",
        super::liveness::TERMINAL,
        super::liveness::EPOCH
    )
}

pub(super) fn fence_and_open(
    ledger: &SqliteLedger,
    epoch: HostEpoch,
) -> Result<HostIngress, LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection.transaction().map_err(storage_error)?;
    let state = host_ingress(&transaction)?;
    require_epoch(epoch, state.epoch)?;
    if state.mode != IngressMode::Closed {
        return Err(LedgerError::Invariant(
            "ingress must be closed before fencing".into(),
        ));
    }
    let next = HostEpoch(
        epoch
            .0
            .checked_add(1)
            .ok_or_else(|| LedgerError::Invariant("host epoch overflow".into()))?,
    );
    super::agent_chat_ledger::prompt_dispatch::steer_cut::end_with_their_turns(
        &transaction,
        epoch,
    )?;
    super::agent_chat_archive::temporary::purge_all(&transaction)?;
    transaction
        .execute(&report_fenced_work(), [])
        .map_err(storage_error)?;
    transaction
        .execute(FENCE, [next.0])
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(HostIngress {
        epoch: next,
        mode: IngressMode::Open,
    })
}
