use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationId, AgentChatRejection, Command, ConversationActivityFact,
    ConversationActivityScope, HostEpoch, Receipt, ReceiptId, WorkPhase,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::SqliteLedger;
use super::agent_chat_queue_commands::receipted;
use super::queries::{host_ingress, storage_error};
use super::tool_settlement::Placement;

const LATEST: &str = "SELECT json_extract(payload, '$.activity.command'), json_extract(payload, '$.activity.phase'), json_extract(payload, '$.runId'), json_extract(payload, '$.activity.turnId'), json_extract(payload, '$.activity.hostEpoch') FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'userCommand' AND json_extract(payload, '$.activity.commandId') = ?2 ORDER BY cursor DESC LIMIT 1";
const WORKSPACE: &str = "SELECT COALESCE(x.execution_path, w.canonical_path) FROM agent_chat_conversations c LEFT JOIN workspaces w ON w.workspace_id = c.workspace_id LEFT JOIN agent_chat_conversation_worktrees x ON x.conversation_id = c.conversation_id WHERE c.conversation_id = ?1";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserCommandStart {
    pub receipt: Receipt,
    pub command_id: String,
    pub workspace_path: Option<String>,
    pub fresh: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserCommandEnd {
    pub phase: WorkPhase,
    pub exit_code: Option<i32>,
    pub output: String,
    pub total_output_bytes: u64,
}

impl SqliteLedger {
    pub fn start_user_command(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        command: &str,
    ) -> Result<UserCommandStart, LedgerError> {
        if receipt_id.0.trim().is_empty() || conversation_id.0.trim().is_empty() {
            return Err(LedgerError::Invariant(
                "user command identity is invalid".into(),
            ));
        }
        let ledger_command = Command {
            receipt_id: receipt_id.clone(),
            idempotency_key: format!("agent-chat-user-command:{}", receipt_id.0),
            host_epoch,
            kind: "agentChatUserCommand".into(),
            payload: serde_json::json!({ "conversationId": conversation_id.0, "command": command }),
        };
        let conflict = LedgerError::Invariant(
            "user command receipt is bound to another conversation or command".into(),
        );
        let command_id = receipt_id.0.clone();
        let mut fresh = false;
        let receipt = receipted(self, &ledger_command, conflict, |transaction| {
            require_open_conversation(transaction, &conversation_id.0)?;
            fresh = true;
            let thread =
                super::conversation_link_ledger::thread_state(transaction, &conversation_id.0)?
                    .ok_or(LedgerError::Rejected(
                        AgentChatRejection::ConversationNotFound,
                    ))?;
            publish(
                transaction,
                Started {
                    conversation: &conversation_id.0,
                    run: thread.run_id.clone(),
                    turn: thread.fact_turn_id(),
                },
                &format!("user-command:{command_id}:started"),
                |scope| ConversationActivityFact::UserCommand {
                    scope,
                    command_id: command_id.clone(),
                    command: command.to_owned(),
                    phase: WorkPhase::Running,
                    exit_code: None,
                    output: String::new(),
                    total_output_bytes: 0,
                },
            )
        })?;
        let workspace_path = self
            .lock()?
            .query_row(WORKSPACE, [&conversation_id.0], |row| row.get(0))
            .optional()
            .map_err(storage_error)?
            .flatten();
        Ok(UserCommandStart {
            receipt,
            command_id,
            workspace_path,
            fresh,
        })
    }

    pub fn record_user_command_output(
        &self,
        conversation_id: &str,
        command_id: &str,
        ordinal: u64,
        text: &str,
    ) -> Result<(), LedgerError> {
        self.user_command_transaction(|transaction| {
            let started = started(transaction, conversation_id, command_id)?;
            publish(
                transaction,
                started.0,
                &format!("user-command:{command_id}:output:{ordinal}"),
                |scope| ConversationActivityFact::UserCommandOutput {
                    scope,
                    command_id: command_id.to_owned(),
                    text: text.to_owned(),
                },
            )
        })
    }

    pub fn end_user_command(
        &self,
        conversation_id: &str,
        command_id: &str,
        end: UserCommandEnd,
    ) -> Result<(), LedgerError> {
        self.user_command_transaction(|transaction| {
            let (started, command) = started(transaction, conversation_id, command_id)?;
            publish(
                transaction,
                started,
                &format!("user-command:{command_id}:ended"),
                |scope| ConversationActivityFact::UserCommand {
                    scope,
                    command_id: command_id.to_owned(),
                    command,
                    phase: end.phase,
                    exit_code: end.exit_code,
                    output: end.output,
                    total_output_bytes: end.total_output_bytes,
                },
            )
        })
    }

    pub fn request_user_command_stop(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        command_id: &str,
    ) -> Result<Receipt, LedgerError> {
        let ledger_command = Command {
            receipt_id: receipt_id.clone(),
            idempotency_key: format!("agent-chat-stop-user-command:{}", receipt_id.0),
            host_epoch,
            kind: "agentChatStopUserCommand".into(),
            payload: serde_json::json!({ "conversationId": conversation_id.0, "commandId": command_id }),
        };
        let conflict =
            LedgerError::Invariant("user command stop receipt is bound to another command".into());
        receipted(self, &ledger_command, conflict, |transaction| match latest(
            transaction,
            &conversation_id.0,
            command_id,
        )? {
            Some(latest)
                if latest.phase == WorkPhase::Running
                    && latest.host_epoch == host_ingress(transaction)?.epoch.0 =>
            {
                Ok(())
            }
            _ => Err(LedgerError::Rejected(
                AgentChatRejection::NothingToInterrupt,
            )),
        })
    }

    fn user_command_transaction(
        &self,
        apply: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<(), LedgerError>,
    ) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        apply(&transaction)?;
        transaction.commit().map_err(storage_error)
    }
}

fn require_open_conversation(
    connection: &Connection,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    connection
        .query_row(
            "SELECT 1 FROM agent_chat_conversations WHERE conversation_id = ?1",
            [conversation_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(storage_error)?
        .ok_or(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound,
        ))?;
    if super::agent_chat_archive::is_archived(connection, conversation_id)? {
        return Err(LedgerError::Rejected(
            AgentChatRejection::ConversationArchived,
        ));
    }
    Ok(())
}

struct Latest {
    command: String,
    phase: WorkPhase,
    run_id: String,
    turn_id: String,
    host_epoch: u64,
}

struct Started<'a> {
    conversation: &'a str,
    run: String,
    turn: String,
}

fn latest(
    connection: &Connection,
    conversation_id: &str,
    command_id: &str,
) -> Result<Option<Latest>, LedgerError> {
    let Some((command, phase, run_id, turn_id, host_epoch)) = connection
        .query_row(LATEST, params![conversation_id, command_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, u64>(4)?,
            ))
        })
        .optional()
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    Ok(Some(Latest {
        command,
        phase: serde_json::from_value(phase.into()).map_err(storage_error)?,
        run_id,
        turn_id,
        host_epoch,
    }))
}

fn started<'a>(
    connection: &Connection,
    conversation_id: &'a str,
    command_id: &str,
) -> Result<(Started<'a>, String), LedgerError> {
    let latest = latest(connection, conversation_id, command_id)?.ok_or_else(|| {
        LedgerError::Invariant(
            "a user command records output and ends only after it started".into(),
        )
    })?;
    Ok((
        Started {
            conversation: conversation_id,
            run: latest.run_id,
            turn: latest.turn_id,
        },
        latest.command,
    ))
}

fn publish(
    connection: &Connection,
    started: Started<'_>,
    identity: &str,
    fact: impl FnOnce(ConversationActivityScope) -> ConversationActivityFact,
) -> Result<(), LedgerError> {
    let scope = ConversationActivityScope {
        conversation_id: started.conversation.to_owned(),
        run_id: started.run,
        turn_id: started.turn,
        host_epoch: host_ingress(connection)?.epoch,
        cursor: 0,
    };
    super::conversation_link_ledger::publish(
        connection,
        &fact(scope),
        identity,
        Placement::OutsideTurnWindow,
    )
}

#[cfg(test)]
#[path = "agent_chat_user_command_tests.rs"]
mod tests;
