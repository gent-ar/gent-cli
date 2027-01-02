use gent_ports::LedgerError;
use gent_types::AgentChatRejection;
use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::sqlite::SqliteLedger;
use crate::sqlite::queries::storage_error;

macro_rules! runs {
    () => {
        "(SELECT run_id FROM runs WHERE conversation_id = ?1)"
    };
}

macro_rules! plans {
    () => {
        "(SELECT plan_id FROM reviewed_plan_artifacts WHERE conversation_id = ?1)"
    };
}

macro_rules! events {
    () => {
        concat!(
            "(SELECT e.event_id FROM events e JOIN agent_chat_temporary_conversations t ON e.cursor > t.events_after WHERE t.conversation_id = ?1 AND (json_extract(e.payload, '$.conversationId') = ?1 OR json_extract(e.payload, '$.runId') IN ",
            runs!(),
            "))"
        )
    };
}

macro_rules! of_runs {
    ($table:literal) => {
        concat!("DELETE FROM ", $table, " WHERE run_id IN ", runs!())
    };
}

const PURGE: &[&str] = &[
    concat!(
        "DELETE FROM normalized_session_batches WHERE lifecycle_event_id IN ",
        events!()
    ),
    concat!("DELETE FROM events WHERE event_id IN ", events!()),
    "DELETE FROM agent_chat_projection_events WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_projection_turns WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_task_facts WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_edited_files WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_hidden_turns WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_transcript_events WHERE conversation_id = ?1",
    "DELETE FROM conversation_activity_facts WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_prompt_dispatches WHERE message_id IN (SELECT message_id FROM conversation_messages WHERE conversation_id = ?1)",
    "DELETE FROM agent_chat_prompt_receipts WHERE conversation_id = ?1",
    "DELETE FROM conversation_message_ordinals WHERE conversation_id = ?1",
    "DELETE FROM turn_attachments WHERE turn_id IN (SELECT turn_id FROM turns WHERE conversation_id = ?1)",
    "DELETE FROM host_mcp_operations WHERE conversation_id = ?1",
    concat!(
        "DELETE FROM reviewed_plan_current WHERE plan_id IN ",
        plans!()
    ),
    concat!(
        "DELETE FROM reviewed_plan_approval_receipts WHERE plan_id IN ",
        plans!(),
        " OR parent_run_id IN ",
        runs!(),
        " OR implementation_run_id IN ",
        runs!()
    ),
    "DELETE FROM reviewed_plan_artifacts WHERE conversation_id = ?1",
    "DELETE FROM conversation_goal_records WHERE goal_id IN (SELECT goal_id FROM conversation_goals WHERE conversation_id = ?1)",
    "DELETE FROM conversation_goals WHERE conversation_id = ?1",
    "DELETE FROM conversation_artifacts WHERE conversation_id = ?1",
    "DELETE FROM conversation_summary_points WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_side_question_cancel_receipts WHERE side_question_id IN (SELECT side_question_id FROM agent_chat_side_questions WHERE conversation_id = ?1)",
    "DELETE FROM agent_chat_side_questions WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_checkpoint_restore_replies WHERE idempotency_key IN (SELECT idempotency_key FROM agent_chat_checkpoint_restore_receipts WHERE conversation_id = ?1)",
    "DELETE FROM agent_chat_checkpoint_restore_receipts WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_file_checkpoints WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_file_edits WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_fork_receipts WHERE conversation_id = ?1 OR source_conversation_id = ?1",
    "DELETE FROM agent_chat_selection_switch_receipts WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_create_receipts WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_session_conversations WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_conversation_configs WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_conversation_states WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_conversation_worktrees WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_conversation_wakes WHERE child_conversation_id = ?1",
    "DELETE FROM agent_chat_conversation_links WHERE child_conversation_id = ?1 OR parent_conversation_id = ?1",
    "DELETE FROM agent_chat_carry_overs WHERE source_conversation_id = ?1 OR target_conversation_id = ?1",
    "DELETE FROM archived_conversations WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_temporary_conversations WHERE conversation_id = ?1",
    "DELETE FROM agent_chat_conversations WHERE conversation_id = ?1",
    concat!(
        "DELETE FROM agent_chat_steer_targets WHERE run_id IN ",
        runs!(),
        " OR message_id IN (SELECT message_id FROM conversation_messages WHERE conversation_id = ?1)"
    ),
    "DELETE FROM pending_provider_permissions WHERE conversation_id = ?1",
    "DELETE FROM conversation_messages WHERE conversation_id = ?1",
    of_runs!("run_version_locks"),
    of_runs!("run_leases"),
    of_runs!("worktree_leases"),
    of_runs!("run_session_bindings"),
    of_runs!("run_lifecycle_facts"),
    of_runs!("run_checkpoints"),
    of_runs!("agent_chat_run_accounts"),
    of_runs!("agent_chat_run_selections"),
    "DELETE FROM turns WHERE conversation_id = ?1",
    "UPDATE automation_runs SET conversation_id = NULL WHERE conversation_id = ?1",
    "DELETE FROM runs WHERE conversation_id = ?1",
    "DELETE FROM conversations WHERE conversation_id = ?1",
];

const DISCARD: &str =
    "UPDATE agent_chat_temporary_conversations SET discarded = 1 WHERE conversation_id = ?1";
const SETTLE_DISPATCHES: &str = "UPDATE agent_chat_prompt_dispatches SET state = 'settled' WHERE state <> 'settled' AND message_id IN (SELECT message_id FROM conversation_messages WHERE conversation_id = ?1)";

pub(in crate::sqlite) fn record(
    transaction: &Transaction<'_>,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    transaction
        .execute(
            "INSERT INTO agent_chat_temporary_conversations (conversation_id, events_after) VALUES (?1, (SELECT COALESCE(MAX(cursor), 0) FROM events))",
            [conversation_id],
        )
        .map(|_| ())
        .map_err(storage_error)
}

pub(in crate::sqlite) fn is_discarded(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_temporary_conversations WHERE conversation_id = ?1 AND discarded = 1)",
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(in crate::sqlite) fn is_temporary(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_temporary_conversations WHERE conversation_id = ?1)",
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(in crate::sqlite) fn purge_all(transaction: &Transaction<'_>) -> Result<(), LedgerError> {
    let temporary = transaction
        .prepare("SELECT conversation_id FROM agent_chat_temporary_conversations")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(storage_error)?;
    temporary
        .iter()
        .try_for_each(|conversation_id| purge(transaction, conversation_id))
}

fn purge(transaction: &Transaction<'_>, conversation_id: &str) -> Result<(), LedgerError> {
    PURGE.iter().try_for_each(|statement| {
        transaction
            .execute(statement, [conversation_id])
            .map(|_| ())
            .map_err(storage_error)
    })
}

impl SqliteLedger {
    pub fn discard_temporary_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<bool, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let (temporary, exists) = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_temporary_conversations WHERE conversation_id = ?1), EXISTS(SELECT 1 FROM agent_chat_conversations WHERE conversation_id = ?1)",
                [conversation_id],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
            )
            .map_err(storage_error)?;
        if exists && !temporary {
            return Err(LedgerError::Rejected(
                AgentChatRejection::ConversationNotTemporary,
            ));
        }
        if !temporary {
            return Ok(false);
        }
        for statement in [DISCARD, SETTLE_DISPATCHES] {
            transaction
                .execute(statement, [conversation_id])
                .map_err(storage_error)?;
        }
        transaction.commit().map_err(storage_error)?;
        Ok(true)
    }

    pub fn purge_discarded_conversation(&self, conversation_id: &str) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if is_discarded(&transaction, conversation_id)? {
            purge(&transaction, conversation_id)?;
        }
        transaction.commit().map_err(storage_error)
    }
}

#[cfg(test)]
#[path = "temporary_conversations_tests.rs"]
mod tests;
