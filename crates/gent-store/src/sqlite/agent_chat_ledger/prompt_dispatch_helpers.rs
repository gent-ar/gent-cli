use gent_ports::LedgerError;
use gent_types::{
    AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider, AgentChatRunId, HostEpoch,
    Receipt, ReceiptId, ReceiptStatus,
};
use rusqlite::{Transaction, TransactionBehavior, params};

use super::super::super::SqliteLedger;
use super::super::super::queries::storage_error;
use super::require_open;

pub(super) fn valid_owner(coordinator_id: &str) -> Result<(), LedgerError> {
    (!coordinator_id.trim().is_empty() && coordinator_id.len() <= 512)
        .then_some(())
        .ok_or_else(|| LedgerError::Invariant("agent chat dispatch coordinator is invalid".into()))
}

pub(super) fn fail_prelaunch(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: gent_types::HostEpoch,
    error: &str,
    failure_code: Option<gent_types::AgentChatFailureCode>,
) -> Result<(), LedgerError> {
    valid_owner(coordinator_id)?;
    if message_id.trim().is_empty() || error.is_empty() || error.len() > 64 * 1024 {
        return Err(LedgerError::Invariant(
            "agent chat prelaunch failure is invalid".into(),
        ));
    }
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    require_open(&transaction, host_epoch)?;
    let (run_id, turn_id): (String, String) = transaction
        .query_row(
            "SELECT run_id, turn_id FROM conversation_messages WHERE message_id = ?1",
            [message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(storage_error)?;
    let changed = transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'settled' WHERE message_id = ?1 AND coordinator_id = ?2 AND host_epoch = ?3 AND (state IN ('claimed', 'launching') OR (state = 'started' AND NOT EXISTS (SELECT 1 FROM run_session_bindings WHERE run_id = ?4)))",
            params![message_id, coordinator_id, host_epoch.0, run_id],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(LedgerError::Invariant(
            "agent chat dispatch is not owned by this coordinator".into(),
        ));
    }
    if !crate::sqlite::turn_terminal::settle(
        &transaction,
        &turn_id,
        host_epoch,
        gent_types::DurableTurnPhase::Failed,
    )? {
        return Err(LedgerError::Invariant(
            "agent chat terminal turn is not active".into(),
        ));
    }
    crate::sqlite::turn_terminal::append_failure_notice(
        &transaction,
        &turn_id,
        &format!(
            "{}{message_id}",
            failure_code.map_or(
                "prelaunch-failed:",
                gent_types::AgentChatFailureCode::event_prefix
            )
        ),
        error,
    )?;
    transaction.commit().map_err(storage_error)
}

pub(crate) fn saved(
    transaction: &Transaction<'_>,
    message_id: &str,
) -> Result<AgentChatPromptSaved, LedgerError> {
    transaction
        .query_row(
            "SELECT r.receipt_id, r.idempotency_key, r.host_epoch, p.run_id, p.tool_source_ids_json, m.message_id, m.turn_id, m.conversation_id, t.sequence, m.text, m.text_digest_sha256, p.disposition FROM agent_chat_prompt_receipts p JOIN receipts r ON r.idempotency_key = p.idempotency_key JOIN conversation_messages m ON m.message_id = p.message_id JOIN turns t ON t.turn_id = p.turn_id WHERE p.message_id = ?1",
            [message_id],
            |row| {
                Ok(AgentChatPromptSaved {
                    receipt: Receipt {
                        receipt_id: ReceiptId(row.get(0)?),
                        idempotency_key: row.get(1)?,
                        status: ReceiptStatus::Settled,
                        host_epoch: gent_types::HostEpoch(row.get(2)?),
                    },
                    run_id: AgentChatRunId(row.get(3)?),
                    tool_source_ids: serde_json::from_str(&row.get::<_, String>(4)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    message: gent_types::ConversationMessage {
                        message_id: row.get(5)?,
                        turn_id: row.get(6)?,
                        conversation_id: row.get(7)?,
                        run_id: row.get(3)?,
                        sequence: row.get(8)?,
                        text: row.get(9)?,
                        text_digest_sha256: row.get(10)?,
                    },
                    disposition: match row.get::<_, String>(11)?.as_str() {
                        "send" => AgentChatPromptDisposition::Send,
                        "queue" => AgentChatPromptDisposition::Queue,
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    },
                    delivery: gent_types::AgentChatPromptDelivery::AwaitingProvider,
                })
            },
        )
        .map_err(storage_error)
}

pub(super) fn begin_turn(
    transaction: &Transaction<'_>,
    turn_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    transaction
        .execute(
            "UPDATE turns SET host_epoch = ?1 WHERE turn_id = ?2",
            params![host_epoch.0, turn_id],
        )
        .map(|_| ())
        .map_err(storage_error)
}

pub(super) fn dispatch_state(
    transaction: &rusqlite::Connection,
    message_id: &str,
) -> Result<String, LedgerError> {
    transaction
        .query_row(
            "SELECT state FROM agent_chat_prompt_dispatches WHERE message_id = ?1",
            [message_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(super) fn has_pending(
    ledger: &SqliteLedger,
    provider: AgentChatProvider,
) -> Result<bool, LedgerError> {
    let connection = ledger.read()?;
    connection
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id JOIN agent_chat_run_selections s ON s.run_id = m.run_id WHERE s.provider = ?1 AND d.state IN {} AND {} = 'pending' AND m.run_id = (SELECT current.run_id FROM runs current JOIN agent_chat_run_selections selected ON selected.run_id = current.run_id WHERE current.conversation_id = m.conversation_id ORDER BY current.rowid DESC LIMIT 1))",
                super::super::super::liveness::MAY_READ_PENDING,
                super::super::super::liveness::dispatch_state("d")
            ),
            params![provider_name(provider)],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage_error)
}

pub(super) const fn provider_name(provider: AgentChatProvider) -> &'static str {
    match provider {
        AgentChatProvider::Claude => "claude",
        AgentChatProvider::Codex => "codex",
        AgentChatProvider::Claurst => "claurst",
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DispatchTransition {
    expected: &'static str,
    state: &'static str,
    retain_owner: bool,
    rejected: bool,
}

impl DispatchTransition {
    pub(super) const LAUNCH: Self = Self::new("claimed", "launching", true);
    pub(super) const START: Self = Self::new("launching", "started", true);
    pub(super) const RELEASE_CLAIM: Self = Self::new("claimed", "pending", false);
    pub(super) const RELEASE_UNSTARTED: Self = Self::new("launching", "pending", false);
    pub(super) const REJECT_UNSTARTED: Self = Self {
        rejected: true,
        ..Self::RELEASE_UNSTARTED
    };
    pub(super) const SETTLE: Self = Self::new("started", "settled", true);

    const fn new(expected: &'static str, state: &'static str, retain_owner: bool) -> Self {
        Self {
            expected,
            state,
            retain_owner,
            rejected: false,
        }
    }
}

pub(super) fn launch(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let step = DispatchTransition::LAUNCH;
    transition_with(ledger, message_id, coordinator_id, host_epoch, step, |tx| {
        super::super::super::goal_ledger::follow_up::apply_at_launch(tx, message_id, host_epoch)
    })
}

pub(super) fn transition(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
    step: DispatchTransition,
) -> Result<(), LedgerError> {
    transition_with(ledger, message_id, coordinator_id, host_epoch, step, |_| {
        Ok(())
    })
}

pub(super) fn transition_with(
    ledger: &SqliteLedger,
    message_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
    step: DispatchTransition,
    record: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<(), LedgerError>,
) -> Result<(), LedgerError> {
    let DispatchTransition {
        expected,
        state,
        retain_owner,
        rejected,
    } = step;
    valid_owner(coordinator_id)?;
    if message_id.trim().is_empty() {
        return Err(LedgerError::Invariant(
            "agent chat dispatch message is invalid".into(),
        ));
    }
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    require_open(&transaction, host_epoch)?;
    let changed = if retain_owner {
        transaction.execute(
            "UPDATE agent_chat_prompt_dispatches SET state = ?1 WHERE message_id = ?2 AND state = ?3 AND coordinator_id = ?4 AND host_epoch = ?5",
            params![state, message_id, expected, coordinator_id, host_epoch.0],
        )
    } else {
        transaction.execute(
            "UPDATE agent_chat_prompt_dispatches SET state = ?1, coordinator_id = NULL, host_epoch = NULL WHERE message_id = ?2 AND state = ?3 AND coordinator_id = ?4 AND host_epoch = ?5",
            params![state, message_id, expected, coordinator_id, host_epoch.0],
        )
    }.map_err(storage_error)?;
    if changed != 1 {
        return Err(LedgerError::Invariant(
            "agent chat dispatch is not owned by this coordinator".into(),
        ));
    }
    record(&transaction)?;
    if state == "pending" {
        finish_pending_transition(&transaction, message_id, host_epoch, rejected)?;
    }
    transaction.commit().map_err(storage_error)
}

pub(super) fn finish_pending_transition(
    transaction: &Transaction<'_>,
    message_id: &str,
    host_epoch: HostEpoch,
    rejected: bool,
) -> Result<(), LedgerError> {
    if rejected {
        super::super::super::agent_chat_steer_target::reject(transaction, message_id, host_epoch)?;
    } else {
        super::super::super::agent_chat_steer_target::release(transaction, message_id)?;
    }
    super::super::super::agent_chat_stop::withdraw_if_marked(transaction, message_id, host_epoch)?;
    super::super::switch_queue::carry_undispatched_prompts(transaction)
}
