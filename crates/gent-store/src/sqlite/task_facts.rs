use std::collections::BTreeSet;

use gent_ports::LedgerError;
use gent_types::{
    AgentChatProjectionEvent, ConversationActivityFact, TaskChange, ToolActivity, created_task_id,
};
use rusqlite::{Connection, Transaction, params};

use super::agent_chat_projection_ledger::{COLUMNS, event};
use super::hidden_turns::visible_turn;
use super::queries::storage_error;

#[path = "carry_overs.rs"]
pub(super) mod carry_overs;
#[path = "edited_files.rs"]
pub(super) mod edited_files;

const MAX_SCANNED: usize = 2048;
const MAX_CARRIED: usize = 512;
const RECORD_CALL: &str = "INSERT OR IGNORE INTO agent_chat_task_facts (conversation_id, projection_cursor, turn_id, tool_use_id, kind, task_id) SELECT conversation_id, cursor, ?2, ?3, ?4, ?5 FROM agent_chat_projection_events WHERE source_event_id = 'activity:' || ?1";
const RECORD_OUTPUT: &str = "INSERT OR IGNORE INTO agent_chat_task_facts (conversation_id, projection_cursor, turn_id, tool_use_id, kind, task_id) SELECT p.conversation_id, p.cursor, ?2, ?3, 'output', ?4 FROM agent_chat_projection_events p WHERE p.source_event_id = 'activity:' || ?1 AND EXISTS (SELECT 1 FROM agent_chat_task_facts t WHERE t.conversation_id = p.conversation_id AND t.tool_use_id = ?3 AND t.kind = 'create')";
const RECENT: &str = concat!(
    "SELECT t.projection_cursor, t.tool_use_id, t.kind, t.task_id FROM agent_chat_task_facts t WHERE t.conversation_id = ?1 AND t.projection_cursor < ?2 AND t.projection_cursor >= COALESCE((SELECT s.projection_cursor FROM agent_chat_task_facts s WHERE s.conversation_id = ?1 AND s.kind = 'snapshot' AND s.projection_cursor < ?2 AND ",
    visible_turn!("s.turn_id"),
    " ORDER BY s.projection_cursor DESC LIMIT 1), 0) AND ",
    visible_turn!("t.turn_id"),
    " ORDER BY t.projection_cursor DESC LIMIT ?3"
);

struct Recorded {
    cursor: u64,
    tool_use_id: String,
    kind: String,
    task_id: Option<String>,
}

pub(super) fn record(
    transaction: &Transaction<'_>,
    event_id: &str,
    fact: &ConversationActivityFact,
) -> Result<(), LedgerError> {
    let turn_id = &fact.scope().turn_id;
    let recorded = match fact {
        ConversationActivityFact::ToolActivity { activity, .. } => {
            let Some((kind, task_id)) = list_change(activity) else {
                return Ok(());
            };
            transaction
                .prepare_cached(RECORD_CALL)
                .and_then(|mut insert| {
                    insert.execute(params![
                        event_id,
                        turn_id,
                        activity.tool_use_id,
                        kind,
                        task_id
                    ])
                })
        }
        ConversationActivityFact::ToolOutput {
            tool_use_id,
            text,
            is_partial: false,
            ..
        } => {
            let Some(task_id) = created_task_id(text) else {
                return Ok(());
            };
            transaction
                .prepare_cached(RECORD_OUTPUT)
                .and_then(|mut insert| {
                    insert.execute(params![event_id, turn_id, tool_use_id, task_id])
                })
        }
        _ => return Ok(()),
    };
    if recorded.map_err(storage_error)? == 0 {
        return Ok(());
    }
    carry_overs::release(transaction, &fact.scope().conversation_id)?;
    super::agent_chat_projection_ledger::append_summary(
        transaction,
        &fact.scope().conversation_id,
        &format!("task:{event_id}"),
    )
}

fn list_change(activity: &ToolActivity) -> Option<(&'static str, Option<&str>)> {
    if activity.parent_tool_use_id.is_some() {
        return None;
    }
    Some(match activity.task_change()? {
        TaskChange::Snapshot(_) => ("snapshot", None),
        TaskChange::Create { .. } => ("create", None),
        TaskChange::Update {
            task_id, subject, ..
        } => (
            if subject.is_some() {
                "rename"
            } else {
                "status"
            },
            Some(task_id),
        ),
    })
}

pub(super) fn carried(
    connection: &Connection,
    conversation_id: &str,
    from_cursor: u64,
) -> Result<Vec<AgentChatProjectionEvent>, LedgerError> {
    let cursors = carried_cursors(connection, conversation_id, from_cursor)?;
    let mut statement = connection
        .prepare_cached(&events_at_cursors())
        .map_err(storage_error)?;
    statement
        .query_map(
            [serde_json::to_string(&cursors).map_err(storage_error)?],
            event,
        )
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)
}

fn events_at_cursors() -> String {
    format!("{COLUMNS} WHERE cursor IN (SELECT value FROM json_each(?1)) ORDER BY cursor")
}

pub(super) fn carried_cursors(
    connection: &Connection,
    conversation_id: &str,
    from_cursor: u64,
) -> Result<Vec<u64>, LedgerError> {
    let newest_first = connection
        .prepare_cached(RECENT)
        .map_err(storage_error)?
        .query_map(params![conversation_id, from_cursor, MAX_SCANNED], |row| {
            Ok(Recorded {
                cursor: row.get(0)?,
                tool_use_id: row.get(1)?,
                kind: row.get(2)?,
                task_id: row.get(3)?,
            })
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    Ok(current_list(newest_first))
}

fn current_list(mut facts: Vec<Recorded>) -> Vec<u64> {
    let mut settled = BTreeSet::new();
    facts.retain(|fact| fact.kind != "status" || settled.insert(fact.task_id.clone()));
    facts.truncate(MAX_CARRIED);
    let created = facts
        .iter()
        .filter(|fact| fact.kind == "create")
        .map(|fact| fact.tool_use_id.clone())
        .collect::<BTreeSet<_>>();
    facts.retain(|fact| fact.kind != "output" || created.contains(&fact.tool_use_id));
    let known = facts
        .iter()
        .filter(|fact| fact.kind == "output")
        .map(|fact| fact.task_id.clone())
        .collect::<BTreeSet<_>>();
    facts.retain(|fact| {
        !matches!(fact.kind.as_str(), "status" | "rename") || known.contains(&fact.task_id)
    });
    facts.iter().map(|fact| fact.cursor).collect()
}

pub(super) fn current(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Vec<ConversationActivityFact>, LedgerError> {
    before(connection, conversation_id, i64::MAX.unsigned_abs())
}

fn before(
    connection: &Connection,
    conversation_id: &str,
    cursor: u64,
) -> Result<Vec<ConversationActivityFact>, LedgerError> {
    carried(connection, conversation_id, cursor)?
        .into_iter()
        .map(|mut event| serde_json::from_value(event.payload["activity"].take()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)
}

#[cfg(test)]
#[path = "task_facts_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "task_facts_cost_tests.rs"]
mod cost_tests;
