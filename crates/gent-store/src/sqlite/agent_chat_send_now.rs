use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationId, AgentChatRejection, AgentChatRunId, ConversationActivityFact,
    ConversationActivityScope, HostEpoch, Receipt, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::SqliteLedger;
use super::agent_chat_queue_activity::append;
use super::agent_chat_queue_commands::{queue_command, receipted};
use super::agent_chat_stop::{CANCEL_ON_RETURN_KEY_PREFIX, WITHDRAW_ON_RETURN_KEY_PREFIX};
use super::queries::{find_event, storage_error};

struct Prompt {
    run_id: String,
    turn_id: String,
    recorded: String,
    state: String,
    joined: Option<String>,
    returns_to_composer: bool,
}

impl Prompt {
    fn removed(&self) -> bool {
        self.returns_to_composer && self.joined.as_deref() == Some("claimed")
    }

    fn waiting(&self) -> bool {
        match self.state.as_str() {
            "awaiting_readiness" | "provisioning" | "pending" => true,
            "claimed" | "launching" => self.joined.as_deref() == Some("claimed"),
            _ => false,
        }
    }

    fn left_by_an_earlier_gentd(&self) -> bool {
        self.state != self.recorded
    }
}

pub(super) fn request(
    ledger: &SqliteLedger,
    receipt_id: &ReceiptId,
    epoch: HostEpoch,
    conversation: &AgentChatConversationId,
    message: &str,
) -> Result<(Receipt, AgentChatRunId, Option<String>), LedgerError> {
    let command = queue_command(
        receipt_id,
        epoch,
        conversation,
        message,
        format!("agent-chat-steer-queued-prompt:{message}:{}", receipt_id.0),
        "agentChatSteerQueuedPrompt",
    )?;
    let conflict = LedgerError::Invariant("send now receipt is bound to another prompt".into());
    let mut decided = None;
    let receipt = receipted(ledger, &command, conflict, |transaction| {
        decided = Some(apply(
            transaction,
            receipt_id,
            epoch,
            conversation,
            message,
        )?);
        Ok(())
    })?;
    let (run, turn) = if let Some(decided) = decided {
        decided
    } else {
        let connection = ledger.lock()?;
        let prompt = find(&connection, conversation, message)?.ok_or_else(rejected)?;
        (AgentChatRunId(prompt.run_id), None)
    };
    Ok((receipt, run, turn))
}

pub(super) fn apply(
    transaction: &Transaction<'_>,
    receipt_id: &ReceiptId,
    epoch: HostEpoch,
    conversation: &AgentChatConversationId,
    message: &str,
) -> Result<(AgentChatRunId, Option<String>), LedgerError> {
    let prompt = find(transaction, conversation, message)?.ok_or_else(rejected)?;
    let own_run = AgentChatRunId(prompt.run_id.clone());
    let event_id = format!("agent-chat-steer:{}:requested", receipt_id.0);
    if find_event(transaction, &event_id)?.is_some() {
        return Ok((own_run, None));
    }
    let left_queue = |outcome: &str| {
        find_event(
            transaction,
            &format!("agent-chat-queue:{message}:{outcome}"),
        )
        .map(|event| event.is_some())
    };
    if prompt.removed() || left_queue("canceled")? || left_queue("withdrawn")? {
        return Err(rejected());
    }
    if !prompt.waiting() {
        return Ok((own_run, None));
    }
    if prompt.left_by_an_earlier_gentd() {
        super::agent_chat_steer_target::requeue(transaction, message)?;
    }
    let running = running_turn(transaction, &conversation.0)?;
    let interrupted = match running.clone() {
        Some((run, turn)) if !super::turn_terminal::cause::steered(transaction, &turn)? => {
            let run = AgentChatRunId(run);
            super::agent_chat_steer_interrupt::record(
                transaction,
                epoch,
                conversation,
                &run,
                &turn,
            )?;
            Some((run, turn))
        }
        _ => None,
    };
    if interrupted.is_some() || !requested(transaction, &conversation.0, message)? {
        let (run_id, turn_id) = running.unwrap_or((prompt.run_id, prompt.turn_id));
        append(
            transaction,
            event_id,
            receipt_id.clone(),
            ConversationActivityFact::PromptSteerRequested {
                scope: ConversationActivityScope {
                    conversation_id: conversation.0.clone(),
                    run_id,
                    turn_id,
                    host_epoch: epoch,
                    cursor: 0,
                },
                message_id: message.into(),
                receipt_id: receipt_id.0.clone(),
            },
        )?;
    }
    Ok(match interrupted {
        Some((run, turn)) => (run, Some(turn)),
        None => (own_run, None),
    })
}

fn running_turn_query() -> String {
    format!(
        "SELECT t.run_id, t.turn_id FROM turns t WHERE t.conversation_id = ?1 AND {} AND NOT {} AND NOT EXISTS(SELECT 1 FROM conversation_messages m JOIN agent_chat_steer_targets s ON s.message_id = m.message_id WHERE m.turn_id = t.turn_id AND s.state = 'claimed') ORDER BY t.rowid DESC LIMIT 1",
        super::liveness::turn_open("t"),
        super::liveness::not_begun("t"),
    )
}

pub(super) fn running_turn(
    connection: &Connection,
    conversation: &str,
) -> Result<Option<(String, String)>, LedgerError> {
    connection
        .query_row(&running_turn_query(), [conversation], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(storage_error)
}

fn find(
    connection: &Connection,
    conversation: &AgentChatConversationId,
    message: &str,
) -> Result<Option<Prompt>, LedgerError> {
    connection
        .query_row(
            &format!(
                "SELECT m.run_id, m.turn_id, d.state, {}, s.state, EXISTS(SELECT 1 FROM receipts r WHERE r.idempotency_key IN (?3 || m.message_id, ?4 || m.message_id)) FROM conversation_messages m JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id LEFT JOIN agent_chat_steer_targets s ON s.message_id = m.message_id WHERE m.message_id = ?1 AND m.conversation_id = ?2",
                super::liveness::dispatch_state("d"),
            ),
            params![
                message,
                conversation.0,
                WITHDRAW_ON_RETURN_KEY_PREFIX,
                CANCEL_ON_RETURN_KEY_PREFIX
            ],
            |row| {
                Ok(Prompt {
                    run_id: row.get(0)?,
                    turn_id: row.get(1)?,
                    recorded: row.get(2)?,
                    state: row.get(3)?,
                    joined: row.get(4)?,
                    returns_to_composer: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(storage_error)
}

fn requested(
    connection: &Connection,
    conversation: &str,
    message: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT json_extract(payload, '$.type') = 'promptSteerRequested' FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.type') IN ('promptSteerRequested', 'promptSteerRejected') AND json_extract(payload, '$.messageId') = ?2 ORDER BY cursor DESC LIMIT 1",
            params![conversation, message],
            |row| row.get(0),
        )
        .optional()
        .map(|requested| requested.unwrap_or(false))
        .map_err(storage_error)
}

fn rejected() -> LedgerError {
    LedgerError::Rejected(AgentChatRejection::QueuedPromptNotSteerable)
}

#[cfg(test)]
#[path = "agent_chat_send_now_plan_tests.rs"]
mod plan_tests;
