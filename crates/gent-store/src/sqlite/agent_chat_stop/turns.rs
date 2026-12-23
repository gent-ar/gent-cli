use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationId, Command, ConversationActivityFact, ConversationActivityScope,
    DurableTurnPhase, HostEpoch,
};
use rusqlite::{Connection, Transaction};

use super::super::agent_chat_queue_activity::append;
use super::super::queries::storage_error;
use super::super::{SqliteLedger, liveness, turn_terminal};
use super::SENT_BY_GENT;

impl SqliteLedger {
    pub fn queue_follows(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        queue_follows(&*self.read()?, conversation_id)
    }
}

fn queue_follows(connection: &Connection, conversation_id: &str) -> Result<bool, LedgerError> {
    connection
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id JOIN agent_chat_prompt_receipts p ON p.message_id = d.message_id WHERE m.conversation_id = ?1 AND (p.disposition = 'queue' OR {SENT_BY_GENT}) AND {} NOT IN ('settled', 'unprovable'))",
                liveness::dispatch_state("d")
            ),
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(super) fn end_unlaunched(
    transaction: &Transaction<'_>,
    conversation_id: &str,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let unlaunched = super::messages(
        transaction,
        &format!(
            "SELECT m.turn_id, 0 FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id WHERE m.conversation_id = ?1 AND {} = 'pending' ORDER BY d.created_rowid",
            liveness::dispatch_state("d")
        ),
        conversation_id,
    )?;
    for (turn_id, _) in unlaunched {
        transaction
            .execute(
                "UPDATE agent_chat_prompt_dispatches SET state = 'settled', coordinator_id = NULL, host_epoch = NULL WHERE message_id IN (SELECT message_id FROM conversation_messages WHERE turn_id = ?1)",
                [&turn_id],
            )
            .map_err(storage_error)?;
        turn_terminal::settle(
            transaction,
            &turn_id,
            host_epoch,
            DurableTurnPhase::Interrupted,
        )?;
    }
    Ok(())
}

pub(super) fn request_interrupts(
    transaction: &Transaction<'_>,
    command: &Command,
    conversation_id: &AgentChatConversationId,
) -> Result<(), LedgerError> {
    let mut statement = transaction
        .prepare(&format!("SELECT t.run_id, t.turn_id FROM turns t WHERE t.conversation_id = ?1 AND {} AND NOT EXISTS(SELECT 1 FROM agent_chat_steer_targets s JOIN conversation_messages m ON m.message_id = s.message_id WHERE m.turn_id = t.turn_id AND s.state = 'claimed') ORDER BY t.rowid", liveness::turn_open("t")))
        .map_err(storage_error)?;
    let turns = statement
        .query_map([&conversation_id.0], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(storage_error)?
        .collect::<Result<Vec<(String, String)>, _>>()
        .map_err(storage_error)?;
    for (run_id, turn_id) in turns {
        append(
            transaction,
            format!("agent-chat-interrupt:{}:{turn_id}", command.receipt_id.0),
            command.receipt_id.clone(),
            ConversationActivityFact::InterruptRequested {
                scope: ConversationActivityScope {
                    conversation_id: conversation_id.0.clone(),
                    run_id,
                    turn_id,
                    host_epoch: command.host_epoch,
                    cursor: 0,
                },
            },
        )?;
    }
    Ok(())
}
