use gent_ports::{ConversationStateLedger, IngressMode, LedgerError};
use gent_types::{
    AgentChatConversationId, AgentChatConversationState,
    AgentChatConversationStateChange as Change, AgentChatRejection, Command, HostEpoch, Receipt,
    ReceiptId, UsageLimitResume,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::SqliteLedger;
use super::agent_chat_queue_commands::receipted;
use super::epoch::require_epoch;
use super::queries::{host_ingress, storage_error};

const SEES_COMPLETION: &str = "?2 >= MIN(completed_cursor, (SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events e WHERE e.conversation_id = ?1))";

impl ConversationStateLedger for SqliteLedger {
    fn change_conversation_state(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        change: &Change,
        now_unix_ms: u64,
    ) -> Result<(Receipt, AgentChatConversationState), LedgerError> {
        if receipt_id.0.trim().is_empty() {
            return Err(LedgerError::Invariant(
                "conversation state receipt is invalid".into(),
            ));
        }
        let command = Command {
            receipt_id: receipt_id.clone(),
            idempotency_key: format!("agent-chat-conversation-state:{}", receipt_id.0),
            host_epoch,
            kind: "agentChatChangeConversationState".into(),
            payload: serde_json::json!({ "conversationId": conversation_id.0, "change": change }),
        };
        let conflict =
            LedgerError::Invariant("conversation state receipt is bound to another change".into());
        let receipt = receipted(self, &command, conflict, |transaction| {
            apply(transaction, &conversation_id.0, change, now_unix_ms)
        })?;
        Ok((receipt, read(&*self.read()?, &conversation_id.0)?))
    }

    fn visit_conversation(
        &self,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        through_cursor: u64,
        opened: bool,
    ) -> Result<AgentChatConversationState, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let ingress = host_ingress(&transaction)?;
        require_epoch(host_epoch, ingress.epoch)?;
        if ingress.mode == IngressMode::Closed {
            return Err(LedgerError::IngressClosed {
                epoch: ingress.epoch,
            });
        }
        require_conversation(&transaction, &conversation_id.0)?;
        transaction
            .execute(
                &format!(
                    "UPDATE agent_chat_conversation_states
                     SET visited_cursor = CASE WHEN {SEES_COMPLETION} THEN MAX(visited_cursor, completed_cursor) ELSE visited_cursor END,
                         marked_unread = CASE WHEN ?3 THEN 0 ELSE marked_unread END
                     WHERE conversation_id = ?1
                       AND ((completed_cursor > visited_cursor AND {SEES_COMPLETION}) OR (?3 AND marked_unread = 1))"
                ),
                params![conversation_id.0, through_cursor, opened],
            )
            .map_err(storage_error)?;
        let state = read(&transaction, &conversation_id.0)?;
        transaction.commit().map_err(storage_error)?;
        Ok(state)
    }

    fn wake_expired_snoozes(&self, now_unix_ms: u64) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "UPDATE agent_chat_conversation_states SET snoozed_until_unix_ms = NULL WHERE snoozed_until_unix_ms <= ?1",
                [now_unix_ms],
            )
            .map(|_| ())
            .map_err(storage_error)
    }

    fn next_conversation_deadline(&self) -> Result<Option<u64>, LedgerError> {
        self.read()?
            .query_row(
                "SELECT MIN(deadline) FROM (
                     SELECT MIN(snoozed_until_unix_ms) AS deadline FROM agent_chat_conversation_states WHERE snoozed_until_unix_ms IS NOT NULL
                     UNION ALL
                     SELECT MIN(resume_at_unix_ms) FROM agent_chat_conversation_states WHERE resume_at_reset = 1 AND resume_at_unix_ms IS NOT NULL
                 )",
                [],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }
}

pub(super) fn read(
    connection: &Connection,
    conversation_id: &str,
) -> Result<AgentChatConversationState, LedgerError> {
    connection
        .query_row(
            "SELECT pinned_at_unix_ms, archived_at_unix_ms, settled_at_unix_ms,
                    CASE WHEN snoozed_until_unix_ms > unixepoch('subsec') * 1000 THEN snoozed_until_unix_ms END,
                    marked_unread = 1 OR completed_cursor > visited_cursor,
                    resume_at_reset, resume_at_unix_ms, resume_attempt
             FROM agent_chat_conversation_states WHERE conversation_id = ?1",
            [conversation_id],
            |row| {
                let attempt = row.get(7)?;
                Ok(AgentChatConversationState {
                    pinned_at_unix_ms: row.get(0)?,
                    archived_at_unix_ms: row.get(1)?,
                    settled_at_unix_ms: row.get(2)?,
                    snoozed_until_unix_ms: row.get(3)?,
                    unread: row.get(4)?,
                    resume_at_reset: row.get(5)?,
                    usage_limit_resume: row.get::<_, Option<u64>>(6)?.map(|resume_at_unix_ms| {
                        UsageLimitResume {
                            resume_at_unix_ms,
                            attempt,
                            max_attempts: gent_core::MAX_USAGE_LIMIT_RESUME_ATTEMPTS,
                        }
                    }),
                })
            },
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(storage_error)
}

pub(super) fn is_archived(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_conversation_states WHERE conversation_id = ?1 AND archived_at_unix_ms IS NOT NULL)",
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

fn apply(
    connection: &Connection,
    conversation_id: &str,
    change: &Change,
    now_unix_ms: u64,
) -> Result<(), LedgerError> {
    require_conversation(connection, conversation_id)?;
    let (assignment, value) = match change {
        Change::Pin => (
            "pinned_at_unix_ms = COALESCE(pinned_at_unix_ms, ?2)",
            Some(now_unix_ms),
        ),
        Change::Unpin => ("pinned_at_unix_ms = ?2", None),
        Change::Archive => (
            "archived_at_unix_ms = COALESCE(archived_at_unix_ms, ?2), settled_at_unix_ms = NULL, snoozed_until_unix_ms = NULL, resume_at_unix_ms = NULL",
            Some(now_unix_ms),
        ),
        Change::Unarchive => ("archived_at_unix_ms = ?2", None),
        Change::Settle => (
            "settled_at_unix_ms = COALESCE(settled_at_unix_ms, ?2), snoozed_until_unix_ms = NULL",
            Some(now_unix_ms),
        ),
        Change::Unsettle => ("settled_at_unix_ms = ?2", None),
        Change::Snooze { until_unix_ms } if *until_unix_ms <= now_unix_ms => {
            return Err(LedgerError::Rejected(AgentChatRejection::SnoozeTimePassed));
        }
        Change::Snooze { until_unix_ms } => (
            "snoozed_until_unix_ms = ?2, settled_at_unix_ms = NULL",
            Some(*until_unix_ms),
        ),
        Change::Unsnooze => ("snoozed_until_unix_ms = ?2", None),
        Change::MarkUnread => ("marked_unread = ?2", Some(1)),
        Change::ResumeAtReset { enabled } => (
            "resume_at_unix_ms = CASE ?2 WHEN 1 THEN resume_at_unix_ms END, resume_turn_id = CASE WHEN ?2 = 1 AND resume_at_reset = 1 THEN resume_turn_id END, resume_attempt = CASE WHEN ?2 = 1 AND resume_at_reset = 1 THEN resume_attempt ELSE 0 END, resume_at_reset = ?2",
            Some(u64::from(*enabled)),
        ),
    };
    connection
        .execute(
            "INSERT OR IGNORE INTO agent_chat_conversation_states (conversation_id) VALUES (?1)",
            [conversation_id],
        )
        .map_err(storage_error)?;
    connection
        .execute(
            &format!(
                "UPDATE agent_chat_conversation_states SET {assignment} WHERE conversation_id = ?1"
            ),
            params![conversation_id, value],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn require_conversation(connection: &Connection, conversation_id: &str) -> Result<(), LedgerError> {
    connection
        .query_row(
            "SELECT 1 FROM agent_chat_conversations WHERE conversation_id = ?1 AND NOT EXISTS (SELECT 1 FROM archived_conversations a WHERE a.conversation_id = ?1)",
            [conversation_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(storage_error)?
        .ok_or(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound,
        ))
}

#[cfg(test)]
#[path = "conversation_state_tests.rs"]
mod tests;
