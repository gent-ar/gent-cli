use gent_ports::{AgentChatCheckpointLedger, LedgerError};
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointRestore, AgentChatCheckpointRestored,
    AgentChatCheckpointSaved, AgentChatFileCheckpoint, AgentChatRunId,
    AgentChatTurnCheckpointCapture, Command, Receipt, ReceiptId, ReceiptStatus,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

use super::super::SqliteLedger;
use super::super::queries::{insert_receipt, storage_error};

#[path = "checkpoint_reads.rs"]
mod reads;
#[path = "checkpoint_restore.rs"]
mod restore;
use reads::{find, list};
use restore::{open_turn_exists, restore_persist};

impl SqliteLedger {
    pub fn conversation_has_open_turn(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        open_turn_exists(&*self.lock()?, conversation_id)
    }
}

impl AgentChatCheckpointLedger for SqliteLedger {
    fn save_turn_checkpoint(
        &self,
        capture: &AgentChatTurnCheckpointCapture,
        max_retained: usize,
    ) -> Result<AgentChatCheckpointSaved, LedgerError> {
        save(self, capture, max_retained)
    }

    fn list_file_checkpoints(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<AgentChatFileCheckpoint>, LedgerError> {
        list(&*self.lock()?, conversation_id)
    }

    fn latest_checkpoint_commit(
        &self,
        conversation_id: &str,
    ) -> Result<Option<String>, LedgerError> {
        self.lock()?
            .query_row(
                "SELECT commit_oid FROM agent_chat_file_checkpoints WHERE conversation_id = ?1 ORDER BY created_at_unix_ms DESC, rowid DESC LIMIT 1",
                [conversation_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(storage_error)
    }

    fn restore_file_checkpoint(
        &self,
        restore: &AgentChatCheckpointRestore,
        idempotency_key: &str,
        run_id: &AgentChatRunId,
    ) -> Result<AgentChatCheckpointRestored, LedgerError> {
        restore_persist(self, restore, idempotency_key, run_id)
    }
}

fn save(
    ledger: &SqliteLedger,
    capture: &AgentChatTurnCheckpointCapture,
    max_retained: usize,
) -> Result<AgentChatCheckpointSaved, LedgerError> {
    validate(capture)?;
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    if let Some(checkpoint) = find(&transaction, &capture.checkpoint_id)? {
        if checkpoint.conversation_id != capture.conversation_id
            || checkpoint.turn_id.as_deref() != Some(capture.turn_id.as_str())
            || checkpoint.boundary != capture.boundary
        {
            return Err(LedgerError::Invariant(
                "agent chat checkpoint id is owned by another turn boundary".into(),
            ));
        }
        return Ok(AgentChatCheckpointSaved {
            checkpoint,
            created: false,
            evicted_checkpoint_ids: Vec::new(),
        });
    }
    let idempotency_key = format!("agent-chat-checkpoint:{}", capture.checkpoint_id);
    insert_receipt(
        &transaction,
        &Receipt {
            receipt_id: ReceiptId(idempotency_key.clone()),
            idempotency_key: idempotency_key.clone(),
            status: ReceiptStatus::Settled,
            host_epoch: capture.host_epoch,
        },
        &Command {
            receipt_id: ReceiptId(idempotency_key.clone()),
            idempotency_key: idempotency_key.clone(),
            host_epoch: capture.host_epoch,
            kind: "agentChatCaptureCheckpoint".into(),
            payload: json!({
                "checkpointId": capture.checkpoint_id,
                "conversationId": capture.conversation_id.0,
                "turnId": capture.turn_id,
                "boundary": capture.boundary.as_str(),
            }),
        },
    )?;
    transaction
        .execute(
            "INSERT INTO agent_chat_file_checkpoints (checkpoint_id, idempotency_key, conversation_id, run_id, message_ordinal, created_at_unix_ms, turn_id, boundary, commit_oid, changed_files_json, changed_files_truncated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                capture.checkpoint_id,
                idempotency_key,
                capture.conversation_id.0,
                capture.run_id.0,
                message_ordinal(&transaction, capture)?,
                capture.created_at_unix_ms,
                capture.turn_id,
                capture.boundary.as_str(),
                capture.commit,
                serde_json::to_string(&capture.changed_files).map_err(storage_error)?,
                capture.changed_files_truncated,
            ],
        )
        .map_err(storage_error)?;
    let evicted_checkpoint_ids =
        evict_oldest(&transaction, &capture.conversation_id.0, max_retained)?;
    let checkpoint = find(&transaction, &capture.checkpoint_id)?
        .ok_or_else(|| LedgerError::Storage("saved agent chat checkpoint is missing".into()))?;
    transaction.commit().map_err(storage_error)?;
    Ok(AgentChatCheckpointSaved {
        checkpoint,
        created: true,
        evicted_checkpoint_ids,
    })
}

fn validate(capture: &AgentChatTurnCheckpointCapture) -> Result<(), LedgerError> {
    let valid = [
        capture.checkpoint_id.as_str(),
        &capture.conversation_id.0,
        &capture.run_id.0,
        &capture.turn_id,
    ]
    .iter()
    .all(|value| !value.trim().is_empty());
    valid.then_some(()).ok_or_else(|| {
        LedgerError::Invariant("agent chat checkpoint identities must be nonempty".into())
    })
}

fn message_ordinal(
    transaction: &Transaction<'_>,
    capture: &AgentChatTurnCheckpointCapture,
) -> Result<u64, LedgerError> {
    let prompt = transaction
        .query_row(
            "SELECT o.ordinal FROM conversation_messages m JOIN conversation_message_ordinals o ON o.message_id = m.message_id WHERE m.turn_id = ?1 AND m.conversation_id = ?2",
            params![capture.turn_id, capture.conversation_id.0],
            |row| row.get::<_, u64>(0),
        )
        .optional()
        .map_err(storage_error)?;
    match (prompt, capture.boundary) {
        (Some(ordinal), AgentChatCheckpointBoundary::TurnStart) => Ok(ordinal.saturating_sub(1)),
        (Some(ordinal), AgentChatCheckpointBoundary::TurnEnd) => Ok(ordinal),
        (None, _) => transaction
            .query_row(
                "SELECT COALESCE(MAX(ordinal), 0) FROM conversation_message_ordinals WHERE conversation_id = ?1",
                [&capture.conversation_id.0],
                |row| row.get(0),
            )
            .map_err(storage_error),
    }
}

fn evict_oldest(
    transaction: &Transaction<'_>,
    conversation_id: &str,
    max_retained: usize,
) -> Result<Vec<String>, LedgerError> {
    let max_retained = i64::try_from(max_retained)
        .map_err(|_| LedgerError::Invariant("checkpoint retention limit overflow".into()))?;
    let stale: Vec<(String, bool)> = {
        let mut statement = transaction
            .prepare(
                "SELECT c.checkpoint_id, c.commit_oid IS NOT NULL FROM agent_chat_file_checkpoints c WHERE c.conversation_id = ?1 AND NOT EXISTS (SELECT 1 FROM agent_chat_checkpoint_restore_receipts r WHERE r.checkpoint_id = c.checkpoint_id) ORDER BY c.created_at_unix_ms DESC, c.rowid DESC LIMIT -1 OFFSET ?2",
            )
            .map_err(storage_error)?;
        statement
            .query_map(params![conversation_id, max_retained], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(storage_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?
    };
    for (checkpoint_id, _) in &stale {
        transaction
            .execute(
                "DELETE FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1",
                [checkpoint_id],
            )
            .map_err(storage_error)?;
    }
    Ok(stale
        .into_iter()
        .filter_map(|(checkpoint_id, has_files)| has_files.then_some(checkpoint_id))
        .collect())
}

#[cfg(test)]
#[path = "checkpoint_tests.rs"]
mod tests;
