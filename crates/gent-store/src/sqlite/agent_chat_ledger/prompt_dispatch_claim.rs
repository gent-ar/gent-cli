use gent_ports::LedgerError;
use gent_types::{
    AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider, AgentChatRunId,
    ConversationActivityFact, ConversationActivityScope, DurableTurnPhase, HostEpoch,
};
use rusqlite::{
    OptionalExtension, ToSql, Transaction, TransactionBehavior, params, params_from_iter,
};

use super::super::super::SqliteLedger;
use super::super::super::agent_chat_queue_activity::{append, release};
use super::super::super::queries::storage_error;
use super::super::super::turn_terminal;
use super::helpers;
use super::helpers::saved;
use super::require_open;

fn cancel_inactive_continuation(
    transaction: &Transaction<'_>,
    message_id: &str,
    host_epoch: HostEpoch,
) -> Result<bool, LedgerError> {
    let inactive = transaction
        .query_row(
            "SELECT 1 FROM agent_chat_transcript_events te JOIN conversation_goals g ON g.goal_id = json_extract(te.origin_json, '$.goalId') WHERE te.event_id = 'user:' || ?1 AND json_extract(te.origin_json, '$.kind') = 'goalContinuation' AND g.status <> 'active'",
            [message_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(storage_error)?;
    if inactive.is_none() {
        return Ok(false);
    }
    let prompt = saved(transaction, message_id)?;
    transaction
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'settled', coordinator_id = NULL, host_epoch = NULL WHERE message_id = ?1 AND state = 'pending'",
            [message_id],
        )
        .map_err(storage_error)?;
    turn_terminal::settle(
        transaction,
        &prompt.message.turn_id,
        host_epoch,
        DurableTurnPhase::Cancelled,
    )?;
    append(
        transaction,
        format!("agent-chat-queue:{message_id}:canceled"),
        prompt.receipt.receipt_id.clone(),
        ConversationActivityFact::PromptCanceled {
            scope: ConversationActivityScope {
                conversation_id: prompt.message.conversation_id.clone(),
                run_id: prompt.message.run_id.clone(),
                turn_id: prompt.message.turn_id.clone(),
                host_epoch,
                cursor: 0,
            },
            message_id: message_id.into(),
        },
    )?;
    Ok(true)
}

fn waiting(excluded_run_ids: &[AgentChatRunId]) -> String {
    let excluded = (!excluded_run_ids.is_empty()).then(|| {
        format!(
            " AND m.run_id NOT IN ({})",
            std::iter::repeat_n("?", excluded_run_ids.len())
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    format!(
        "SELECT d.message_id, m.run_id, m.conversation_id FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id JOIN agent_chat_run_selections s ON s.run_id = m.run_id WHERE s.provider = ?1 AND d.state IN {} AND {} = 'pending' AND NOT EXISTS(SELECT 1 FROM runs earlier_run JOIN turns earlier ON earlier.run_id = earlier_run.run_id WHERE earlier_run.conversation_id = m.conversation_id AND earlier_run.run_id <> m.run_id AND {}) AND m.run_id = (SELECT current.run_id FROM runs current JOIN agent_chat_run_selections selected ON selected.run_id = current.run_id WHERE current.conversation_id = m.conversation_id ORDER BY current.rowid DESC LIMIT 1){} ORDER BY EXISTS(SELECT 1 FROM conversation_activity_facts steer WHERE steer.conversation_id = m.conversation_id AND json_extract(steer.payload, '$.type') = 'promptSteerRequested' AND json_extract(steer.payload, '$.messageId') = d.message_id) DESC, d.created_rowid",
        super::super::super::liveness::MAY_READ_PENDING,
        super::super::super::liveness::dispatch_state("d"),
        super::super::super::liveness::turn_open("earlier"),
        excluded.unwrap_or_default(),
    )
}

fn waiting_parameters<'a>(
    provider: &'a &'a str,
    excluded_run_ids: &'a [AgentChatRunId],
) -> Vec<&'a dyn ToSql> {
    std::iter::once(provider as &dyn ToSql)
        .chain(
            excluded_run_ids
                .iter()
                .map(|run_id| &run_id.0 as &dyn ToSql),
        )
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NextLaunch {
    pub run_id: AgentChatRunId,
    pub conversation_id: String,
    pub message: String,
}

impl SqliteLedger {
    pub fn next_launches(
        &self,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Vec<NextLaunch>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&waiting(excluded_run_ids))
            .map_err(storage_error)?;
        let provider = helpers::provider_name(provider);
        let mut rows = statement
            .query(params_from_iter(
                waiting_parameters(&provider, excluded_run_ids).iter(),
            ))
            .map_err(storage_error)?;
        let mut next: Vec<NextLaunch> = Vec::new();
        while let Some(row) = rows.next().map_err(storage_error)? {
            let run_id = AgentChatRunId(row.get(1).map_err(storage_error)?);
            if next.iter().all(|launch| launch.run_id != run_id) {
                next.push(NextLaunch {
                    run_id,
                    message: row.get(0).map_err(storage_error)?,
                    conversation_id: row.get(2).map_err(storage_error)?,
                });
            }
        }
        Ok(next)
    }
}

pub(super) fn claim_excluding_runs(
    ledger: &SqliteLedger,
    coordinator_id: &str,
    host_epoch: HostEpoch,
    provider: AgentChatProvider,
    excluded_run_ids: &[AgentChatRunId],
) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
    helpers::valid_owner(coordinator_id)?;
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    require_open(&transaction, host_epoch)?;
    super::super::switch_queue::carry_undispatched_prompts(&transaction)?;
    let query = format!("{} LIMIT 1", waiting(excluded_run_ids));
    let provider = helpers::provider_name(provider);
    let parameters = waiting_parameters(&provider, excluded_run_ids);
    let message_id = loop {
        let candidate = transaction
            .query_row(&query, params_from_iter(parameters.iter()), |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(storage_error)?;
        let Some(message_id) = candidate else {
            break None;
        };
        super::super::super::agent_chat_steer_target::settle_stale(
            &transaction,
            &message_id,
            host_epoch,
        )?;
        if helpers::dispatch_state(&transaction, &message_id)? == "pending"
            && !cancel_inactive_continuation(&transaction, &message_id, host_epoch)?
        {
            break Some(message_id);
        }
    };
    let Some(message_id) = message_id else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    transaction.execute(
        "UPDATE agent_chat_prompt_dispatches SET state = 'claimed', coordinator_id = ?1, host_epoch = ?2 WHERE message_id = ?3 AND state = 'pending'",
        params![coordinator_id, host_epoch.0, message_id],
    ).map_err(storage_error)?;
    let saved = helpers::saved(&transaction, &message_id)?;
    helpers::begin_turn(&transaction, &saved.message.turn_id, host_epoch)?;
    if saved.disposition == AgentChatPromptDisposition::Queue {
        release(&transaction, &saved, host_epoch)?;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(Some(saved))
}

#[cfg(test)]
#[path = "prompt_dispatch_claim_tests.rs"]
mod tests;
