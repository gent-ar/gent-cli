use gent_ports::LedgerError;
use gent_types::{
    AgentChatCheckpointFiles, AgentChatCheckpointPreparation, AgentChatCheckpointRestore,
    AgentChatCheckpointRestored, AgentChatRunId, Command, ConversationActivityFact,
    ConversationActivityScope, ConversationCheckpointRestored, Receipt, ReceiptStatus,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

use super::super::super::agent_chat_runs::{self, NewRun, SelectionColumns};
use super::super::super::queries::{find_receipt, insert_receipt, storage_error};
use super::super::super::{
    SqliteLedger, agent_chat_projection_ledger, agent_chat_queue_activity, conversation_artifacts,
    conversation_delegation_ledger, hidden_turns, liveness, task_facts, usage_limit_resume,
};
use super::super::fork::current_selection;
use super::super::prompt_dispatch::require_open;

pub(super) fn prepare(
    ledger: &SqliteLedger,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
) -> Result<AgentChatCheckpointPreparation, LedgerError> {
    validate(restore)?;
    let mut connection = ledger.lock()?;
    let transaction = connection.transaction().map_err(storage_error)?;
    if let Some(restored) = replayed(&transaction, restore, idempotency_key)? {
        return Ok(AgentChatCheckpointPreparation::Replayed(Box::new(restored)));
    }
    let (_, edits_after) = restorable(&transaction, restore, idempotency_key)?;
    Ok(AgentChatCheckpointPreparation::Ready { edits_after })
}

pub(super) fn settle(
    ledger: &SqliteLedger,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
    run_id: &AgentChatRunId,
    files: &AgentChatCheckpointFiles,
) -> Result<AgentChatCheckpointRestored, LedgerError> {
    validate(restore)?;
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    if let Some(restored) = replayed(&transaction, restore, idempotency_key)? {
        return Ok(restored);
    }
    let (ordinal, _) = restorable(&transaction, restore, idempotency_key)?;
    let complete = files.unrestored_files.is_empty();
    insert_receipt(
        &transaction,
        &Receipt {
            receipt_id: restore.receipt_id.clone(),
            idempotency_key: idempotency_key.to_owned(),
            status: ReceiptStatus::Settled,
            host_epoch: restore.host_epoch,
        },
        &Command {
            receipt_id: restore.receipt_id.clone(),
            idempotency_key: idempotency_key.to_owned(),
            host_epoch: restore.host_epoch,
            kind: "agentChatRestoreCheckpoint".into(),
            payload: json!({
                "conversationId": restore.conversation_id.0,
                "checkpointId": restore.checkpoint_id,
                "runId": run_id.0,
                "restoreFiles": restore.restore_files,
            }),
        },
    )?;
    if complete {
        rewind(
            &transaction,
            restore,
            idempotency_key,
            run_id,
            ordinal,
            files,
        )?;
    }
    let restored = AgentChatCheckpointRestored {
        conversation_id: restore.conversation_id.clone(),
        checkpoint_id: restore.checkpoint_id.clone(),
        run_id: complete.then(|| run_id.clone()),
        visible_through_ordinal: ordinal,
        files: files.clone(),
    };
    transaction
        .execute(
            "INSERT INTO agent_chat_checkpoint_restore_replies (idempotency_key, reply_json) VALUES (?1, ?2)",
            params![
                idempotency_key,
                serde_json::to_string(&restored).map_err(storage_error)?
            ],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(restored)
}

fn rewind(
    transaction: &Transaction<'_>,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
    run_id: &AgentChatRunId,
    ordinal: u64,
    files: &AgentChatCheckpointFiles,
) -> Result<(), LedgerError> {
    let conversation_id = &restore.conversation_id.0;
    let (provider, model, effort, mode, _) = current_selection(transaction, conversation_id)?;
    agent_chat_runs::insert(
        transaction,
        &NewRun {
            run_id: &run_id.0,
            conversation_id,
            parent_run_id: None,
            selection: SelectionColumns {
                provider: &provider,
                model: &model,
                effort: &effort,
                mode: &mode,
            },
            account_id: None,
            account_source: conversation_id,
        },
    )?;
    transaction
        .execute(
            "INSERT INTO agent_chat_checkpoint_restore_receipts (idempotency_key, conversation_id, checkpoint_id, run_id, visible_through_ordinal) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![idempotency_key, conversation_id, restore.checkpoint_id, run_id.0, ordinal],
        )
        .map_err(storage_error)?;
    usage_limit_resume::cancel(transaction, conversation_id)?;
    let hidden_turn_ids = hidden_turns::rewind(
        transaction,
        conversation_id,
        &restore.checkpoint_id,
        ordinal,
    )?;
    conversation_artifacts::summaries::drop_undone_recap(transaction, conversation_id)?;
    conversation_delegation_ledger::forget_hidden(transaction, conversation_id)?;
    task_facts::carry_overs::rematch(transaction, conversation_id)?;
    agent_chat_queue_activity::append_activity(
        transaction,
        format!("agent-chat-checkpoint-restored:{idempotency_key}"),
        restore.receipt_id.clone(),
        "agentChatCheckpointRestored",
        ConversationActivityFact::CheckpointRestored(Box::new(ConversationCheckpointRestored {
            scope: ConversationActivityScope {
                conversation_id: conversation_id.clone(),
                run_id: run_id.0.clone(),
                turn_id: format!("restore:{}", run_id.0),
                host_epoch: restore.host_epoch,
                cursor: 0,
            },
            checkpoint_id: restore.checkpoint_id.clone(),
            recovery_checkpoint_id: files.recovery_checkpoint_id.clone(),
            visible_through_ordinal: ordinal,
            hidden_turn_ids,
        })),
    )?;
    agent_chat_projection_ledger::append_summary(transaction, conversation_id, idempotency_key)
}

fn restorable(
    connection: &Transaction<'_>,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
) -> Result<(u64, Option<i64>), LedgerError> {
    require_open(connection, restore.host_epoch)?;
    if liveness::conversation_has_open_turn(connection, &restore.conversation_id.0)? {
        return Err(LedgerError::Rejected(
            gent_types::AgentChatRejection::CheckpointRestoreBlockedByActiveTurn,
        ));
    }
    if find_receipt(connection, idempotency_key)?.is_some() {
        return Err(LedgerError::Invariant(
            "agent chat checkpoint restore idempotency key is owned by another command".into(),
        ));
    }
    connection
        .query_row(
            "SELECT message_ordinal, edit_position FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1 AND conversation_id = ?2",
            params![restore.checkpoint_id, restore.conversation_id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(storage_error)?
        .ok_or_else(|| {
            LedgerError::Invariant(
                "agent chat checkpoint does not belong to the restoring conversation".into(),
            )
        })
}

fn replayed(
    connection: &Connection,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
) -> Result<Option<AgentChatCheckpointRestored>, LedgerError> {
    let stored = connection
        .query_row(
            "SELECT p.reply_json, r.receipt_id FROM agent_chat_checkpoint_restore_replies p JOIN receipts r ON r.idempotency_key = p.idempotency_key WHERE p.idempotency_key = ?1",
            [idempotency_key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(storage_error)?;
    let Some((reply, receipt_id)) = stored else {
        return Ok(None);
    };
    let restored: AgentChatCheckpointRestored =
        serde_json::from_str(&reply).map_err(storage_error)?;
    if receipt_id != restore.receipt_id.0
        || restored.conversation_id != restore.conversation_id
        || restored.checkpoint_id != restore.checkpoint_id
        || restored.files.requested() != restore.restore_files
    {
        return Err(LedgerError::Invariant(
            "agent chat checkpoint restore retry conflicts with durable ownership".into(),
        ));
    }
    Ok(Some(restored))
}

fn validate(restore: &AgentChatCheckpointRestore) -> Result<(), LedgerError> {
    if restore.receipt_id.0.trim().is_empty()
        || restore.request_id.0.trim().is_empty()
        || restore.conversation_id.0.trim().is_empty()
        || restore.checkpoint_id.trim().is_empty()
    {
        return Err(LedgerError::Invariant(
            "agent chat checkpoint restore identities must be nonempty".into(),
        ));
    }
    if restore.restore_files
        && restore
            .restore_files_confirmation
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(LedgerError::Invariant(
            "restoring files requires an explicit non-empty confirmation".into(),
        ));
    }
    Ok(())
}
