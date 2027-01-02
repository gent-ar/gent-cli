use gent_core::carry_over_prompt;
use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatRejection,
    AgentChatRequestId, AgentChatRunId, Command, HostEpoch, Receipt, ReceiptId,
};
use rusqlite::{Connection, Transaction, params};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::fork::{current_selection, insert_beside};
use crate::sqlite::agent_chat_archive::{is_removed, temporary::is_temporary};
use crate::sqlite::agent_chat_queue_commands::receipted;
use crate::sqlite::agent_chat_read_ledger::metadata;
use crate::sqlite::queries::storage_error;
use crate::sqlite::task_facts::carry_overs;
use crate::sqlite::{SqliteLedger, liveness};

impl SqliteLedger {
    pub fn carry_over_open_tasks(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        source: &AgentChatConversationId,
    ) -> Result<(Receipt, AgentChatConversationId, AgentChatRunId), LedgerError> {
        if receipt_id.0.trim().is_empty() || source.0.trim().is_empty() {
            return Err(LedgerError::Invariant(
                "task carry-over identity is invalid".into(),
            ));
        }
        let command = Command {
            receipt_id: receipt_id.clone(),
            idempotency_key: format!("agent-chat-carry-over:{}", receipt_id.0),
            host_epoch,
            kind: "agentChatCarryOverOpenTasks".into(),
            payload: json!({ "sourceConversationId": source.0 }),
        };
        let conflict = LedgerError::Invariant(
            "task carry-over receipt is bound to another conversation".into(),
        );
        let receipt = receipted(self, &command, conflict, |transaction| {
            require_source(transaction, &source.0)?;
            carry(transaction, receipt_id, host_epoch, &source.0)
        })?;
        let (target, run_id) =
            settled(&*self.read()?, receipt_id, &source.0)?.ok_or_else(|| {
                LedgerError::Invariant(
                    "a settled task carry-over has no target conversation".into(),
                )
            })?;
        Ok((receipt, target, run_id))
    }
}

fn settled(
    connection: &Connection,
    receipt_id: &ReceiptId,
    source: &str,
) -> Result<Option<(AgentChatConversationId, AgentChatRunId)>, LedgerError> {
    let created = derived("conversation", receipt_id);
    if let Some(run) = carry_overs::target_run(connection, &created)? {
        return Ok(Some((AgentChatConversationId(created), run)));
    }
    let Some(target) = carry_overs::latest(connection, source)? else {
        return Ok(None);
    };
    let run = carry_overs::target_run(connection, &target)?;
    Ok(run.map(|run| (AgentChatConversationId(target), run)))
}

fn require_source(transaction: &Transaction<'_>, source: &str) -> Result<(), LedgerError> {
    current_selection(transaction, source)?;
    if is_removed(transaction, source)? || is_temporary(transaction, source)? {
        return Err(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound,
        ));
    }
    Ok(())
}

fn carry(
    transaction: &Transaction<'_>,
    receipt_id: &ReceiptId,
    host_epoch: HostEpoch,
    source: &str,
) -> Result<(), LedgerError> {
    let uncarried = carry_overs::uncarried(transaction, source)?;
    let tasks = uncarried.tasks();
    if tasks.is_empty() && uncarried.carried_to.is_some() {
        return Ok(());
    }
    let working: bool = transaction
        .query_row(
            &format!("SELECT {}", liveness::working("?1")),
            [source],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    if working {
        return Err(LedgerError::Rejected(
            AgentChatRejection::CarryOverSourceRunning,
        ));
    }
    if tasks.is_empty() {
        return Err(LedgerError::Rejected(
            AgentChatRejection::CarryOverNoOpenTasks,
        ));
    }
    let target = AgentChatConversationId(derived("conversation", receipt_id));
    let run_id = AgentChatRunId(derived("run", receipt_id));
    insert_beside(transaction, source, &target, &run_id)?;
    transaction
        .execute(
            "INSERT INTO agent_chat_conversation_configs (conversation_id, revision, system_prompt, append_system_prompt, max_turns, thinking_enabled, disallowed_tools, containment) SELECT ?1, 1, system_prompt, append_system_prompt, max_turns, thinking_enabled, disallowed_tools, containment FROM agent_chat_conversation_configs WHERE conversation_id = ?2 ORDER BY revision DESC LIMIT 1",
            params![target.0, source],
        )
        .map_err(storage_error)?;
    let title = metadata(transaction, source, "title")?;
    let prompt = AgentChatPromptCreate {
        request_id: AgentChatRequestId(derived("prompt-request", receipt_id)),
        receipt_id: ReceiptId(derived("prompt-receipt", receipt_id)),
        host_epoch,
        conversation_id: target.clone(),
        disposition: AgentChatPromptDisposition::Send,
        attachment_ids: Vec::new(),
        tool_source_ids: Vec::new(),
        text: carry_over_prompt(title.as_deref(), &tasks),
    };
    let origin = super::prompt::user_origin(&prompt);
    let saved = super::save_prompt_in(transaction, &prompt, None, &origin, false)?;
    carry_overs::record(
        transaction,
        source,
        &target.0,
        &saved.message.turn_id,
        &tasks,
    )
}

fn derived(kind: &str, receipt_id: &ReceiptId) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-carry-over-v1\0");
    digest.update(kind.as_bytes());
    digest.update([0]);
    digest.update(receipt_id.0.as_bytes());
    format!("{kind}-{:x}", digest.finalize())
}
