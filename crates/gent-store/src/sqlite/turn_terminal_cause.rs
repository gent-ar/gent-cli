use gent_ports::LedgerError;
use gent_types::{ConversationActivityFact, DurableTurnPhase, TurnPhase, TurnTerminalCause};
use rusqlite::{Connection, Transaction, params};

use crate::sqlite::agent_chat_stop::{CANCEL_ON_RETURN_KEY_PREFIX, WITHDRAW_ON_RETURN_KEY_PREFIX};
use crate::sqlite::{cached_statements::first_row, liveness, queries::storage_error};

const RECORDED: &str = "SELECT COALESCE(json_extract(payload, '$.current.cause'), json_extract(payload, '$.cause')) FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.type') = 'terminal' AND json_extract(payload, '$.turnId') = ?3 ORDER BY cursor DESC LIMIT 1";

const CUT_WHILE_RUNNING: &str = "SELECT EXISTS(SELECT 1 FROM turns t WHERE t.turn_id = ?1 AND t.host_epoch IS NOT NULL AND NOT EXISTS(SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = t.conversation_id AND f.run_id = t.run_id AND json_extract(f.payload, '$.turnId') = t.turn_id AND json_extract(f.payload, '$.type') = 'interruptRequested') AND NOT EXISTS(SELECT 1 FROM conversation_messages m JOIN receipts r ON r.idempotency_key IN (?2 || m.message_id, ?3 || m.message_id) WHERE m.turn_id = t.turn_id))";

pub(crate) const STEER_INTERRUPT_KEY_PREFIX: &str = "agent-chat-steer-interrupt:";

pub(in crate::sqlite) fn derive(
    transaction: &Transaction<'_>,
    turn_id: &str,
    phase: DurableTurnPhase,
    cut_by: TurnTerminalCause,
) -> Result<Option<TurnTerminalCause>, LedgerError> {
    if liveness::interrupted_by_restart(transaction, turn_id)? {
        return Ok(Some(TurnTerminalCause::GentdRestarted));
    }
    if phase == DurableTurnPhase::Failed && provider_session_unavailable(transaction, turn_id)? {
        return Ok(Some(TurnTerminalCause::ProviderSessionUnavailable));
    }
    if phase == DurableTurnPhase::Failed {
        return transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_messages m JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id WHERE m.turn_id = ?1 AND d.state IN ('launching', 'unprovable'))",
                [turn_id],
                |row| row.get::<_, bool>(0),
            )
            .map(|unprovable| unprovable.then_some(TurnTerminalCause::DeliveryUnprovable))
            .map_err(storage_error);
    }
    if phase != DurableTurnPhase::Interrupted {
        return Ok(None);
    }
    interruption(transaction, turn_id, cut_by)
}

fn interruption(
    connection: &Connection,
    turn_id: &str,
    cut_by: TurnTerminalCause,
) -> Result<Option<TurnTerminalCause>, LedgerError> {
    if steered(connection, turn_id)? {
        return Ok(Some(TurnTerminalCause::Steered));
    }
    connection
        .query_row(
            CUT_WHILE_RUNNING,
            params![
                turn_id,
                WITHDRAW_ON_RETURN_KEY_PREFIX,
                CANCEL_ON_RETURN_KEY_PREFIX
            ],
            |row| row.get::<_, bool>(0),
        )
        .map(|cut| cut.then_some(cut_by))
        .map_err(storage_error)
}

pub(in crate::sqlite) fn steered(
    connection: &Connection,
    turn_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipts WHERE idempotency_key = ?1)",
            [format!("{STEER_INTERRUPT_KEY_PREFIX}{turn_id}")],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage_error)
}

pub(in crate::sqlite) fn with_interruption_cause(
    connection: &Connection,
    fact: &ConversationActivityFact,
) -> Result<ConversationActivityFact, LedgerError> {
    match fact {
        ConversationActivityFact::Terminal {
            scope,
            phase: TurnPhase::Interrupted,
            cause: None,
        } => Ok(ConversationActivityFact::Terminal {
            scope: scope.clone(),
            phase: TurnPhase::Interrupted,
            cause: interruption(
                connection,
                &scope.turn_id,
                TurnTerminalCause::ProviderInterrupted,
            )?,
        }),
        fact => Ok(fact.clone()),
    }
}

fn provider_session_unavailable(
    transaction: &Transaction<'_>,
    turn_id: &str,
) -> Result<bool, LedgerError> {
    transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_projection_events WHERE conversation_id = (SELECT conversation_id FROM turns WHERE turn_id = ?1) AND kind = 'lifecycle' AND json_extract(payload, '$.turnId') = ?1 AND json_extract(payload, '$.lifecycle.event.type') = 'providerFailure' AND json_extract(payload, '$.lifecycle.event.classification') = 'sessionUnavailable')",
            [turn_id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage_error)
}

pub(in crate::sqlite) fn recorded(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    turn_id: &str,
) -> Result<Option<TurnTerminalCause>, LedgerError> {
    first_row(
        connection,
        RECORDED,
        params![conversation_id, run_id, turn_id],
        |row| row.get::<_, Option<String>>(0),
    )?
    .flatten()
    .map(|cause| serde_json::from_value(cause.into()))
    .transpose()
    .map_err(|error| LedgerError::Storage(error.to_string()))
}
