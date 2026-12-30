use gent_ports::{LedgerError, MAX_PLAN_PURSUIT_BATCH};
use gent_types::{
    AgentChatConversationId, AgentChatRunId, ConversationActivityFact, ConversationActivityScope,
    PlanArtifact, PlanTurn, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::super::agent_chat_queue_activity::append_activity;
use super::super::hidden_turns::visible_turn;
use super::super::queries::{host_ingress, storage_error};
use super::super::reviewed_plan_values::decode;

pub(super) fn current(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<PlanArtifact>, LedgerError> {
    connection
        .query_row(
            concat!("SELECT a.artifact_json, a.status FROM reviewed_plan_current c JOIN reviewed_plan_artifacts a ON a.plan_id = c.plan_id AND a.revision = c.revision WHERE a.conversation_id = ?1 AND ", visible_turn!("a.source_turn_id"), " ORDER BY a.rowid DESC LIMIT 1"),
            [conversation_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(storage_error)?
        .map(|(encoded, status)| decode(&encoded, &status))
        .transpose()
}

const AWAITING_REVIEW: &str = concat!(
    "SELECT conversation_id, run_id, turn_id, content FROM (SELECT t.rowid AS position, t.conversation_id, t.run_id, t.turn_id, (SELECT e.text FROM agent_chat_transcript_events e WHERE e.turn_id = t.turn_id AND e.is_partial = 0 AND (e.kind = 'plan' OR (s.provider = 'claurst' AND e.kind = 'assistantMessage')) ORDER BY e.kind = 'plan' DESC, e.cursor DESC LIMIT 1) AS content FROM agent_chat_run_selections s CROSS JOIN turns t ON t.run_id = s.run_id WHERE s.mode = 'plan' AND t.phase = 'completed' AND ",
    visible_turn!("t.turn_id"),
    " AND t.turn_id NOT IN (SELECT a.source_turn_id FROM reviewed_plan_artifacts a) AND NOT EXISTS (SELECT 1 FROM agent_chat_transcript_events u CROSS JOIN turns later ON later.turn_id = u.turn_id WHERE u.conversation_id = t.conversation_id AND later.rowid > t.rowid AND u.kind = 'userMessage' AND json_extract(u.origin_json, '$.kind') = 'user')) WHERE trim(content, ?2) <> '' ORDER BY position ASC LIMIT ?1"
);
const WHITESPACE: &str = "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";

pub(super) fn turns_awaiting_review(connection: &Connection) -> Result<Vec<PlanTurn>, LedgerError> {
    let limit = i64::try_from(MAX_PLAN_PURSUIT_BATCH).unwrap_or(i64::MAX);
    connection
        .prepare_cached(AWAITING_REVIEW)
        .map_err(storage_error)?
        .query_map(params![limit, WHITESPACE], |row| {
            Ok(PlanTurn {
                conversation_id: AgentChatConversationId(row.get(0)?),
                run_id: AgentChatRunId(row.get(1)?),
                turn_id: row.get(2)?,
                content: row.get(3)?,
            })
        })
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

pub(super) fn publish(connection: &Connection, plan: &PlanArtifact) -> Result<(), LedgerError> {
    let host_epoch = host_ingress(connection)?.epoch;
    append_activity(
        connection,
        format!(
            "plan:{}:{}:{:?}",
            plan.plan_id.0, plan.revision.0, plan.status
        ),
        ReceiptId(format!("plan:{}:{}", plan.plan_id.0, plan.revision.0)),
        "agentChatPlanActivity",
        ConversationActivityFact::PlanUpdated {
            scope: ConversationActivityScope {
                conversation_id: plan.conversation_id.0.clone(),
                run_id: plan.source_run_id.0.clone(),
                turn_id: plan.source_turn_id.clone(),
                host_epoch,
                cursor: 0,
            },
            plan: plan.clone(),
        },
    )
}

pub(in crate::sqlite) fn reject_awaiting_review(
    connection: &Connection,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    let rejected = connection
        .prepare_cached(concat!("UPDATE reviewed_plan_artifacts SET status = 'rejected' WHERE conversation_id = ?1 AND status = 'readyForReview' AND ", visible_turn!("source_turn_id"), " RETURNING plan_id, revision"))
        .map_err(storage_error)?
        .query_map([conversation_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    rejected.iter().try_for_each(|(plan_id, revision)| {
        publish(connection, &stored(connection, plan_id, *revision)?)
    })
}

pub(super) fn stored(
    connection: &Connection,
    plan_id: &str,
    revision: u64,
) -> Result<PlanArtifact, LedgerError> {
    let (encoded, status) = connection
        .query_row(
            "SELECT artifact_json, status FROM reviewed_plan_artifacts WHERE plan_id = ?1 AND revision = ?2",
            params![plan_id, revision],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(storage_error)?;
    decode(&encoded, &status)
}

#[cfg(test)]
#[path = "reviewed_plan_pursuit_plan_tests.rs"]
mod plan_tests;
