use super::queries::storage_error;
use super::{agent_chat_queue_activity as queue, agent_chat_steer_interrupt, turn_terminal};
use gent_ports::LedgerError;
use gent_types::{
    AgentChatProvider, AgentChatQueueDelivery, ConversationActivityFact, ConversationActivityScope,
    HostEpoch, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension};

pub(super) fn queue_delivery(
    db: &Connection,
    conversation: &str,
) -> Result<(AgentChatQueueDelivery, bool), LedgerError> {
    let Some((run, turn)) = super::agent_chat_send_now::running_turn(db, conversation)? else {
        return Ok((AgentChatQueueDelivery::NextTurn, true));
    };
    let provider = db
        .query_row(
            "SELECT provider FROM agent_chat_run_selections WHERE run_id=?1",
            [&run],
            |r| r.get::<_, String>(0),
        )
        .map_err(storage_error)?;
    let provider = super::agent_chat_read_ledger::provider(&provider)?;
    Ok(
        match (
            delivery_into(db, conversation, &run, provider)?,
            turn_terminal::cause::steered(db, &turn)?,
        ) {
            (AgentChatQueueDelivery::JoinTurn, false) => (
                AgentChatQueueDelivery::JoinTurn,
                provider.withdraws_joined_prompts(),
            ),
            _ => (AgentChatQueueDelivery::NextTurn, true),
        },
    )
}

pub(super) fn delivery_into(
    db: &Connection,
    conversation: &str,
    running: &str,
    provider: AgentChatProvider,
) -> Result<AgentChatQueueDelivery, LedgerError> {
    let waits = db
        .query_row(
            &format!(
                "SELECT {}",
                super::agent_chat_runs::on_another_account(
                    "(SELECT r.run_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id=r.run_id WHERE r.conversation_id=?1 ORDER BY r.rowid DESC LIMIT 1)",
                    "?2",
                )
            ),
            [conversation, running],
            |r| r.get(0),
        )
        .map_err(storage_error)?;
    Ok(if waits {
        AgentChatQueueDelivery::NextTurn
    } else {
        provider.queue_delivery()
    })
}

pub(super) fn target(
    db: &Connection,
    message: &str,
) -> Result<Option<(String, String, String, String)>, LedgerError> {
    db.query_row(
        "SELECT receipt_id,run_id,turn_id,state FROM agent_chat_steer_targets WHERE message_id=?1",
        [message],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .optional()
    .map_err(storage_error)
}

pub(super) fn reject(db: &Connection, message: &str, epoch: HostEpoch) -> Result<(), LedgerError> {
    let Some((receipt, run, turn, state)) = target(db, message)? else {
        return Ok(());
    };
    if turn_terminal::cause::steered(db, &turn)? {
        return release(db, message);
    }
    if !matches!(state.as_str(), "requested" | "claimed") {
        return Ok(());
    }
    let conversation = db
        .query_row(
            "SELECT conversation_id FROM conversation_messages WHERE message_id=?1",
            [message],
            |r| r.get::<_, String>(0),
        )
        .map_err(storage_error)?;
    db.execute(
        "UPDATE agent_chat_steer_targets SET state='rejected' WHERE message_id=?1",
        [message],
    )
    .map_err(storage_error)?;
    queue::append(
        db,
        format!("agent-chat-steer:{receipt}:rejected"),
        ReceiptId(receipt.clone()),
        ConversationActivityFact::PromptSteerRejected {
            scope: ConversationActivityScope {
                conversation_id: conversation,
                run_id: run,
                turn_id: turn,
                host_epoch: epoch,
                cursor: 0,
            },
            message_id: message.into(),
            receipt_id: receipt,
            reason: "deliveryRejected".into(),
            provider_message: None,
        },
    )
}

pub(super) fn release(db: &Connection, message: &str) -> Result<(), LedgerError> {
    db.execute(
        "DELETE FROM agent_chat_steer_targets WHERE message_id=?1",
        [message],
    )
    .map_err(storage_error)?;
    agent_chat_steer_interrupt::forget(db, message)
}

pub(super) fn requeue(db: &Connection, message: &str) -> Result<(), LedgerError> {
    release(db, message)?;
    db.execute(
        "UPDATE agent_chat_prompt_dispatches SET state='pending', coordinator_id=NULL, host_epoch=NULL WHERE message_id=?1",
        [message],
    )
    .map(|_| ())
    .map_err(storage_error)
}

pub(super) fn settle_stale(
    db: &rusqlite::Transaction<'_>,
    message: &str,
    epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let stale = db
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_prompt_dispatches d WHERE d.message_id=?1 AND d.state<>'pending' AND {}='pending')",
                super::liveness::dispatch_state("d")
            ),
            [message],
            |r| r.get::<_, bool>(0),
        )
        .map_err(storage_error)?;
    if !stale {
        return Ok(());
    }
    requeue(db, message)?;
    super::agent_chat_stop::withdraw_if_marked(db, message, epoch)
}
