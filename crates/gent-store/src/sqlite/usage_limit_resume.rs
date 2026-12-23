use gent_core::{MAX_USAGE_LIMIT_RESUME_ATTEMPTS, usage_limit_resume_at};
use gent_ports::{LedgerError, UsageLimitResumeLedger};
use gent_types::{
    AgentChatConversationId, AgentChatFailureCode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatPromptOrigin, AgentChatPromptSaved, AgentChatRequestId,
    DueUsageLimitResume, HostEpoch, ReceiptId,
};
use rusqlite::{Connection, TransactionBehavior, params};

use super::SqliteLedger;
use super::agent_chat_ledger::save_prompt_in;
use super::queries::storage_error;

const LATEST: &str = "SELECT x.cursor FROM agent_chat_transcript_events x WHERE x.conversation_id = s.conversation_id AND (x.kind = 'userMessage' OR x.event_id GLOB 'provider-rate-limited:*') ORDER BY x.cursor DESC LIMIT 1";

struct LimitedTurn {
    conversation_id: String,
    turn_id: String,
    resets_at: Option<u64>,
    earlier_attempts: u8,
}

impl UsageLimitResumeLedger for SqliteLedger {
    fn schedule_usage_limit_resumes(&self, now_unix_ms: u64) -> Result<(), LedgerError> {
        let connection = self.lock()?;
        for limited in unscheduled(&connection)? {
            let next = limited.earlier_attempts.saturating_add(1);
            let resume_at = usage_limit_resume_at(
                &limited.conversation_id,
                next,
                limited.resets_at,
                now_unix_ms,
            );
            connection
                .execute(
                    "UPDATE agent_chat_conversation_states SET resume_turn_id = ?2, resume_at_unix_ms = ?3, resume_attempt = ?4 WHERE conversation_id = ?1",
                    params![
                        limited.conversation_id,
                        limited.turn_id,
                        resume_at,
                        next.min(MAX_USAGE_LIMIT_RESUME_ATTEMPTS)
                    ],
                )
                .map_err(storage_error)?;
        }
        Ok(())
    }

    fn due_usage_limit_resumes(
        &self,
        now_unix_ms: u64,
    ) -> Result<Vec<DueUsageLimitResume>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(
                "SELECT s.conversation_id, s.resume_turn_id, s.resume_at_unix_ms,
                        (SELECT json_extract(e.origin_json, '$.goalId') FROM agent_chat_transcript_events e WHERE e.turn_id = s.resume_turn_id AND e.kind = 'userMessage' LIMIT 1)
                 FROM agent_chat_conversation_states s
                 WHERE s.resume_at_reset = 1 AND s.resume_at_unix_ms <= ?1
                 ORDER BY s.resume_at_unix_ms",
            )
            .map_err(storage_error)?;
        statement
            .query_map([now_unix_ms], |row| {
                Ok(DueUsageLimitResume {
                    conversation_id: AgentChatConversationId(row.get(0)?),
                    turn_id: row.get(1)?,
                    resume_at_unix_ms: row.get(2)?,
                    goal_id: row.get(3)?,
                })
            })
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)
    }

    fn submit_usage_limit_resume(
        &self,
        due: &DueUsageLimitResume,
        host_epoch: HostEpoch,
        text: &str,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if !pending(&transaction, due)? {
            return Ok(None);
        }
        let request_id = format!("usage-limit-resume:{}", due.turn_id);
        let saved = save_prompt_in(
            &transaction,
            &AgentChatPromptCreate {
                request_id: AgentChatRequestId(request_id.clone()),
                receipt_id: ReceiptId(request_id),
                host_epoch,
                conversation_id: due.conversation_id.clone(),
                disposition: AgentChatPromptDisposition::Send,
                text: text.into(),
                attachment_ids: Vec::new(),
                tool_source_ids: Vec::new(),
            },
            None,
            &AgentChatPromptOrigin::UsageLimitResume {
                resumes_turn_id: due.turn_id.clone(),
            },
            false,
            None,
        )?;
        transaction.commit().map_err(storage_error)?;
        Ok(Some(saved))
    }

    fn cancel_usage_limit_resume(&self, due: &DueUsageLimitResume) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "UPDATE agent_chat_conversation_states SET resume_at_unix_ms = NULL WHERE conversation_id = ?1 AND resume_turn_id = ?2 AND resume_at_unix_ms = ?3",
                params![due.conversation_id.0, due.turn_id, due.resume_at_unix_ms],
            )
            .map(|_| ())
            .map_err(storage_error)
    }
}

pub(super) fn cancel(connection: &Connection, conversation_id: &str) -> Result<(), LedgerError> {
    connection
        .execute(
            &format!("UPDATE agent_chat_conversation_states AS s SET resume_at_unix_ms = NULL, resume_turn_id = COALESCE((SELECT e.turn_id FROM agent_chat_transcript_events e WHERE e.conversation_id = s.conversation_id AND e.cursor = ({LATEST})), s.resume_turn_id) WHERE s.conversation_id = ?1 AND s.resume_at_reset = 1"),
            [conversation_id],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn pending(connection: &Connection, due: &DueUsageLimitResume) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_chat_conversation_states WHERE conversation_id = ?1 AND resume_turn_id = ?2 AND resume_at_unix_ms = ?3)",
            params![due.conversation_id.0, due.turn_id, due.resume_at_unix_ms],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

fn unscheduled(connection: &Connection) -> Result<Vec<LimitedTurn>, LedgerError> {
    let mut statement = connection
        .prepare_cached(&format!(
            "SELECT s.conversation_id, e.turn_id, e.event_id, s.resume_attempt
             FROM agent_chat_conversation_states s
             JOIN agent_chat_transcript_events e ON e.conversation_id = s.conversation_id AND e.cursor = (
                 {LATEST})
             JOIN turns failed ON failed.turn_id = e.turn_id AND failed.phase = 'failed'
             WHERE s.resume_at_reset = 1 AND s.archived_at_unix_ms IS NULL
               AND s.resume_turn_id IS NOT e.turn_id
               AND e.event_id GLOB 'provider-rate-limited:*'
               AND NOT EXISTS (SELECT 1 FROM archived_conversations a WHERE a.conversation_id = s.conversation_id)
               AND NOT EXISTS (SELECT 1 FROM turns t WHERE t.conversation_id = s.conversation_id AND {})",
            super::liveness::turn_open("t")
        ))
        .map_err(storage_error)?;
    statement
        .query_map([], |row| {
            Ok(LimitedTurn {
                conversation_id: row.get(0)?,
                turn_id: row.get(1)?,
                resets_at: AgentChatFailureCode::resets_at_from_event_id(&row.get::<_, String>(2)?),
                earlier_attempts: row.get(3)?,
            })
        })
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}
