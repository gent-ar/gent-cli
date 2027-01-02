use gent_ports::LedgerError;
use gent_types::{ConversationActivityFact, Event, NormalizedSessionBatch, ReceiptId};
use rusqlite::Transaction;

use super::{
    cached_statements::first_row,
    conversation_activity_ledger,
    queries::{append_event, storage_error},
};

pub(super) const DETACHED_OWNER: &str = "SELECT run_id, json_extract(payload, '$.turnId'), json_extract(payload, '$.activity.phase') = 'background', json_extract(payload, '$.activity.parentToolUseId') FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.type') = 'toolActivity' AND json_extract(payload, '$.activity.toolUseId') = ?2 ORDER BY cursor DESC LIMIT 1";
pub(super) const ENDED_CHILD: &str = "SELECT json_extract(p.payload, '$.activity.cursor') FROM agent_chat_projection_events p INDEXED BY agent_chat_projection_events_by_activity_type WHERE p.conversation_id = ?1 AND p.kind = 'activity' AND json_extract(p.payload, '$.activity.type') = 'workPhase' AND json_extract(p.payload, '$.activity.runId') = ?2 AND json_extract(p.payload, '$.activity.kind') = 'subagent' AND json_extract(p.payload, '$.activity.workId') = ?3 AND json_extract(p.payload, '$.activity.phase') IN ('done', 'failed', 'interrupted') AND p.cursor > (SELECT COALESCE(MAX(s.cursor), 0) FROM agent_chat_projection_events s INDEXED BY agent_chat_projection_events_by_activity_type WHERE s.conversation_id = ?1 AND s.kind = 'activity' AND json_extract(s.payload, '$.activity.type') = 'subagentStarted' AND json_extract(s.payload, '$.activity.runId') = ?2 AND json_extract(s.payload, '$.activity.childId') = ?3) ORDER BY p.cursor DESC LIMIT 1";
pub(super) const REPEATED_TOOL_PHASE: &str = "SELECT cursor, json_extract(payload, '$.activity') FROM conversation_activity_facts INDEXED BY conversation_activity_facts_by_tool WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.type') = 'toolActivity' AND json_extract(payload, '$.turnId') = ?3 AND json_extract(payload, '$.activity.toolUseId') = ?4 ORDER BY cursor DESC LIMIT 1";

pub(super) fn append(
    transaction: &Transaction<'_>,
    batch: &NormalizedSessionBatch,
) -> Result<Option<u64>, LedgerError> {
    let (Some(event_id), Some(activity)) = (&batch.activity_event_id, &batch.activity) else {
        return Ok(None);
    };
    let activity = &super::turn_terminal::cause::with_interruption_cause(transaction, activity)?;
    let activity = &with_recorded_parent(transaction, activity)?;
    let detached_end = detached_end(transaction, activity)?;
    let activity = detached_end.as_ref().unwrap_or(activity);
    if let ConversationActivityFact::ToolActivity { scope, .. } = activity
        && detached_end.is_none()
        && let Some(terminal) =
            super::turn_terminal::unfinished_terminal_cursor(transaction, scope)?
    {
        return Ok(Some(terminal));
    }
    if let Some(recorded) = repeated_tool_phase(transaction, activity)? {
        return Ok(Some(recorded));
    }
    if let Some(ended) = ended_child(transaction, activity)? {
        return Ok(Some(ended));
    }
    if let ConversationActivityFact::Terminal { phase, .. } = activity {
        super::turn_terminal::settle_open_work(
            transaction,
            &batch.turn_id,
            batch.host_epoch,
            phase,
        )?;
    }
    let cursor = append_event(
        transaction,
        &Event {
            cursor: 0,
            event_id: event_id.clone(),
            receipt_id: ReceiptId(format!("providerActivity:{}", batch.run_id)),
            host_epoch: batch.host_epoch,
            kind: "providerActivity".into(),
            payload: serde_json::json!({
                "conversationId": batch.conversation_id,
                "runId": scope(activity).run_id,
                "turnId": scope(activity).turn_id,
                "activity": conversation_activity_ledger::stored::value(activity).map_err(storage_error)?,
            }),
        },
    )?
    .cursor;
    super::task_facts::record(transaction, event_id, activity)?;
    super::task_facts::edited_files::record(transaction, activity, cursor)?;
    conversation_activity_ledger::append(
        transaction,
        &gent_core::with_activity_cursor(activity.clone(), cursor),
    )?;
    if let ConversationActivityFact::WorkPhase {
        scope,
        work_id,
        kind: gent_types::ActivityWorkKind::Subagent,
        phase:
            gent_types::WorkPhase::Done
            | gent_types::WorkPhase::Failed
            | gent_types::WorkPhase::Interrupted,
    } = activity
    {
        super::pending_permission_ledger::settle_for_child(
            transaction,
            &scope.conversation_id,
            &scope.run_id,
            work_id,
        )?;
    }
    Ok(Some(cursor))
}

fn ended_child(
    transaction: &Transaction<'_>,
    activity: &ConversationActivityFact,
) -> Result<Option<u64>, LedgerError> {
    let ConversationActivityFact::WorkPhase {
        scope,
        work_id,
        kind: gent_types::ActivityWorkKind::Subagent,
        ..
    } = activity
    else {
        return Ok(None);
    };
    first_row(
        transaction,
        ENDED_CHILD,
        rusqlite::params![scope.conversation_id, scope.run_id, work_id],
        |row| row.get(0),
    )
}

struct ToolOwner {
    run_id: String,
    turn_id: String,
    background: bool,
    parent_tool_use_id: Option<String>,
}

fn tool_owner(
    transaction: &Transaction<'_>,
    conversation_id: &str,
    tool_use_id: &str,
) -> Result<Option<ToolOwner>, LedgerError> {
    first_row(
        transaction,
        DETACHED_OWNER,
        rusqlite::params![conversation_id, tool_use_id],
        |row| {
            Ok(ToolOwner {
                run_id: row.get(0)?,
                turn_id: row.get(1)?,
                background: row.get(2)?,
                parent_tool_use_id: row.get(3)?,
            })
        },
    )
}

fn with_recorded_parent(
    transaction: &Transaction<'_>,
    fact: &ConversationActivityFact,
) -> Result<ConversationActivityFact, LedgerError> {
    let mut fact = fact.clone();
    if let ConversationActivityFact::ToolActivity { scope, activity } = &mut fact
        && activity.parent_tool_use_id.is_none()
    {
        activity.parent_tool_use_id =
            tool_owner(transaction, &scope.conversation_id, &activity.tool_use_id)?
                .and_then(|owner| owner.parent_tool_use_id);
    }
    Ok(fact)
}

fn detached_end(
    transaction: &Transaction<'_>,
    fact: &ConversationActivityFact,
) -> Result<Option<ConversationActivityFact>, LedgerError> {
    let background = |tool_use_id: &str, conversation_id: &str| {
        tool_owner(transaction, conversation_id, tool_use_id)
            .map(|owner| owner.filter(|owner| owner.background))
    };
    let owner = match fact {
        ConversationActivityFact::ToolActivity { scope, activity }
            if activity.phase != gent_types::ToolPhase::Background =>
        {
            match background(&activity.tool_use_id, &scope.conversation_id)? {
                Some(owner) => Some(owner),
                None => match &activity.parent_tool_use_id {
                    Some(parent) => background(parent, &scope.conversation_id)?,
                    None => None,
                },
            }
        }
        ConversationActivityFact::ToolOutput {
            scope, tool_use_id, ..
        } => background(tool_use_id, &scope.conversation_id)?,
        _ => None,
    };
    Ok(owner.map(|owner| {
        let mut fact = fact.clone();
        if let ConversationActivityFact::ToolActivity { scope, .. }
        | ConversationActivityFact::ToolOutput { scope, .. } = &mut fact
        {
            scope.run_id = owner.run_id;
            scope.turn_id = owner.turn_id;
        }
        fact
    }))
}

fn repeated_tool_phase(
    transaction: &Transaction<'_>,
    activity: &ConversationActivityFact,
) -> Result<Option<u64>, LedgerError> {
    let ConversationActivityFact::ToolActivity { scope, activity } = activity else {
        return Ok(None);
    };
    let recorded = first_row(
        transaction,
        REPEATED_TOOL_PHASE,
        rusqlite::params![
            scope.conversation_id,
            scope.run_id,
            scope.turn_id,
            activity.tool_use_id
        ],
        |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
    )?;
    let Some((cursor, recorded)) = recorded else {
        return Ok(None);
    };
    let recorded: gent_types::ToolActivity =
        serde_json::from_str(&recorded).map_err(storage_error)?;
    Ok((recorded.phase == activity.phase
        && recorded.tool_name == activity.tool_name
        && recorded.parent_tool_use_id == activity.parent_tool_use_id
        && (activity.input.is_none() || recorded.input == activity.input)
        && (activity.output_digest.is_none() || recorded.output_digest == activity.output_digest))
        .then_some(cursor))
}

pub(super) fn scope(fact: &ConversationActivityFact) -> &gent_types::ConversationActivityScope {
    fact.scope()
}

#[cfg(test)]
#[path = "activity_lookup_plan_tests.rs"]
mod plan_tests;

#[cfg(test)]
#[path = "activity_lookup_cost_tests.rs"]
mod cost_tests;
