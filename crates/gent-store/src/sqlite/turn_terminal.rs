use gent_ports::LedgerError;
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, DurableTurnPhase, Event, HostEpoch,
    ReceiptId, TurnPhase, TurnTerminalCause,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{conversation_activity_ledger, pending_permission_ledger, queries};

pub(super) const UNFINISHED_TERMINAL: &str = "SELECT cursor FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.type') = 'terminal' AND json_extract(payload, '$.turnId') = ?3 AND json_extract(payload, '$.phase') <> 'ready' LIMIT 1";

pub(crate) fn settle(
    transaction: &Transaction<'_>,
    turn_id: &str,
    host_epoch: HostEpoch,
    requested: DurableTurnPhase,
) -> Result<bool, LedgerError> {
    activity_phase(requested)?;
    let (conversation_id, run_id) = scope(transaction, turn_id)?;
    let recorded = recorded_phase(transaction, &conversation_id, &run_id, turn_id)?;
    let phase = recorded.unwrap_or(requested);
    let changed = transaction
        .execute(
            "UPDATE turns SET phase = ?1 WHERE turn_id = ?2 AND phase IN ('active', 'waitingPermission', 'waitingQuestion')",
            params![phase_name(phase), turn_id],
        )
        .map_err(queries::storage_error)?;
    if changed == 0 && (recorded.is_none() || current_phase(transaction, turn_id)? != recorded) {
        return Ok(false);
    }
    if recorded.is_some() {
        pending_permission_ledger::settle_for_turn(transaction, turn_id)?;
        return Ok(true);
    }
    settle_open_work(transaction, turn_id, host_epoch, &activity_phase(phase)?)?;
    append(
        transaction,
        &conversation_id,
        &run_id,
        turn_id,
        host_epoch,
        phase,
    )?;
    Ok(true)
}

pub(super) fn settle_open_work(
    transaction: &Transaction<'_>,
    turn_id: &str,
    host_epoch: HostEpoch,
    phase: &TurnPhase,
) -> Result<(), LedgerError> {
    pending_permission_ledger::settle_for_turn(transaction, turn_id)?;
    if *phase == TurnPhase::Ready {
        super::tool_settlement::settle_finished_turn(transaction, turn_id, host_epoch)
    } else {
        super::tool_settlement::settle_unfinished_turn(transaction, turn_id, host_epoch)
    }
}

pub(super) fn unfinished_terminal_cursor(
    connection: &Connection,
    scope: &ConversationActivityScope,
) -> Result<Option<u64>, LedgerError> {
    connection
        .query_row(
            UNFINISHED_TERMINAL,
            params![scope.conversation_id, scope.run_id, scope.turn_id],
            |row| row.get::<_, u64>(0),
        )
        .optional()
        .map_err(queries::storage_error)
}

pub(super) fn record_published(
    connection: &Connection,
    turn_id: &str,
    phase: &TurnPhase,
) -> Result<(), LedgerError> {
    let durable = match phase {
        TurnPhase::Ready => DurableTurnPhase::Completed,
        TurnPhase::Interrupted => DurableTurnPhase::Interrupted,
        TurnPhase::Cancelled => DurableTurnPhase::Cancelled,
        TurnPhase::Failed => DurableTurnPhase::Failed,
        _ => return Ok(()),
    };
    connection
        .execute(
            "UPDATE turns SET phase = ?1 WHERE turn_id = ?2 AND phase IN ('active', 'waitingPermission', 'waitingQuestion')",
            params![phase_name(durable), turn_id],
        )
        .map(|_| ())
        .map_err(queries::storage_error)
}

fn current_phase(
    transaction: &Transaction<'_>,
    turn_id: &str,
) -> Result<Option<DurableTurnPhase>, LedgerError> {
    transaction
        .query_row(
            "SELECT phase FROM turns WHERE turn_id = ?1",
            [turn_id],
            |row| super::conversations::decode_phase(&row.get::<_, String>(0)?),
        )
        .optional()
        .map_err(queries::storage_error)
}

fn scope(transaction: &Transaction<'_>, turn_id: &str) -> Result<(String, String), LedgerError> {
    transaction
        .query_row(
            "SELECT conversation_id, run_id FROM turns WHERE turn_id = ?1",
            params![turn_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(queries::storage_error)
}

fn recorded_phase(
    transaction: &Transaction<'_>,
    conversation_id: &str,
    run_id: &str,
    turn_id: &str,
) -> Result<Option<DurableTurnPhase>, LedgerError> {
    let recorded = transaction
        .query_row(
            "SELECT json_extract(payload, '$.phase') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.type') = 'terminal' AND json_extract(payload, '$.turnId') = ?3 LIMIT 1",
            params![conversation_id, run_id, turn_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(queries::storage_error)?;
    recorded.map_or(Ok(None), |value| match value.as_str() {
        "ready" => Ok(Some(DurableTurnPhase::Completed)),
        "interrupted" => Ok(Some(DurableTurnPhase::Interrupted)),
        "cancelled" => Ok(Some(DurableTurnPhase::Cancelled)),
        "failed" => Ok(Some(DurableTurnPhase::Failed)),
        _ => Err(LedgerError::Invariant(
            "terminal activity carries a non-terminal phase".into(),
        )),
    })
}

fn append(
    transaction: &Transaction<'_>,
    conversation_id: &str,
    run_id: &str,
    turn_id: &str,
    host_epoch: HostEpoch,
    phase: DurableTurnPhase,
) -> Result<(), LedgerError> {
    let fact = ConversationActivityFact::Terminal {
        scope: ConversationActivityScope {
            conversation_id: conversation_id.into(),
            run_id: run_id.into(),
            turn_id: turn_id.into(),
            host_epoch,
            cursor: 0,
        },
        phase: activity_phase(phase)?,
        cause: cause(transaction, turn_id, phase)?,
    };
    let event = queries::append_event(
        transaction,
        &Event {
            cursor: 0,
            event_id: format!("agent-chat-terminal:{turn_id}:{}", phase_name(phase)),
            receipt_id: ReceiptId(format!("agentChatTerminal:{turn_id}")),
            host_epoch,
            kind: "providerActivity".into(),
            payload: serde_json::json!({
                "conversationId": conversation_id,
                "runId": run_id,
                "turnId": turn_id,
                "activity": fact,
            }),
        },
    )?;
    conversation_activity_ledger::append(
        transaction,
        &gent_core::with_activity_cursor(fact, event.cursor),
    )
}

pub(crate) const STEER_INTERRUPT_KEY_PREFIX: &str = "agent-chat-steer-interrupt:";

fn cause(
    transaction: &Transaction<'_>,
    turn_id: &str,
    phase: DurableTurnPhase,
) -> Result<Option<TurnTerminalCause>, LedgerError> {
    if super::liveness::interrupted_by_restart(transaction, turn_id)? {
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
            .map_err(queries::storage_error);
    }
    if phase != DurableTurnPhase::Interrupted {
        return Ok(None);
    }
    Ok(steered(transaction, turn_id)?.then_some(TurnTerminalCause::Steered))
}

pub(super) fn steered(connection: &Connection, turn_id: &str) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipts WHERE idempotency_key = ?1)",
            [format!("{STEER_INTERRUPT_KEY_PREFIX}{turn_id}")],
            |row| row.get::<_, bool>(0),
        )
        .map_err(queries::storage_error)
}

pub(super) fn with_steer_cause(
    connection: &Connection,
    fact: &ConversationActivityFact,
) -> Result<ConversationActivityFact, LedgerError> {
    match fact {
        ConversationActivityFact::Terminal {
            scope,
            phase: TurnPhase::Interrupted,
            cause: None,
        } if steered(connection, &scope.turn_id)? => Ok(ConversationActivityFact::Terminal {
            scope: scope.clone(),
            phase: TurnPhase::Interrupted,
            cause: Some(TurnTerminalCause::Steered),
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
        .map_err(queries::storage_error)
}

fn activity_phase(phase: DurableTurnPhase) -> Result<TurnPhase, LedgerError> {
    match phase {
        DurableTurnPhase::Completed => Ok(TurnPhase::Ready),
        DurableTurnPhase::Interrupted => Ok(TurnPhase::Interrupted),
        DurableTurnPhase::Cancelled => Ok(TurnPhase::Cancelled),
        DurableTurnPhase::Failed => Ok(TurnPhase::Failed),
        DurableTurnPhase::Active
        | DurableTurnPhase::WaitingPermission
        | DurableTurnPhase::WaitingQuestion => Err(LedgerError::Invariant(
            "turn settlement phase is not terminal".into(),
        )),
    }
}

const fn phase_name(phase: DurableTurnPhase) -> &'static str {
    match phase {
        DurableTurnPhase::Completed => "completed",
        DurableTurnPhase::Interrupted => "interrupted",
        DurableTurnPhase::Cancelled => "cancelled",
        DurableTurnPhase::Failed => "failed",
        DurableTurnPhase::Active => "active",
        DurableTurnPhase::WaitingPermission => "waitingPermission",
        DurableTurnPhase::WaitingQuestion => "waitingQuestion",
    }
}

pub(crate) fn append_failure_notice(
    transaction: &Transaction<'_>,
    turn_id: &str,
    event_id: &str,
    text: &str,
) -> Result<(), LedgerError> {
    let (conversation_id, run_id) = scope(transaction, turn_id)?;
    transaction
        .execute(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial, recorded_at_unix_ms) VALUES (?1, (SELECT COALESCE(MAX(cursor), 0) + 1 FROM agent_chat_transcript_events WHERE conversation_id = ?1), ?2, ?3, ?4, 'notice', ?5, 0, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            params![conversation_id, event_id, turn_id, run_id, text],
        )
        .map(|_| ())
        .map_err(queries::storage_error)
}
