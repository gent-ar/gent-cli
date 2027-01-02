use std::collections::BTreeSet;

use gent_ports::LedgerError;
use gent_types::{
    ActivityWorkKind, AgentChatBackgroundWork, ConversationActivityFact, Event, ReceiptId,
    ToolActivity, ToolPhase, WorkPhase,
};
use rusqlite::{Connection, Transaction, params_from_iter, types::Value};

use super::{cached_statements::first_row, conversation_activity_ledger, queries};

const OPEN: &str = "SELECT f.cursor, f.payload FROM conversation_activity_facts f INDEXED BY conversation_activity_facts_by_background WHERE json_extract(f.payload, '$.type') = 'toolActivity' AND json_extract(f.payload, '$.activity.phase') = 'background' AND NOT EXISTS (SELECT 1 FROM conversation_activity_facts g WHERE g.conversation_id = f.conversation_id AND g.cursor > f.cursor AND json_extract(g.payload, '$.type') = 'toolActivity' AND json_extract(g.payload, '$.activity.toolUseId') = json_extract(f.payload, '$.activity.toolUseId'))";
const OPEN_CHILDREN: &str = "SELECT f.cursor, f.payload FROM runs r CROSS JOIN conversation_activity_facts f INDEXED BY conversation_activity_facts_by_type ON f.conversation_id = r.conversation_id AND f.run_id = r.run_id AND json_extract(f.payload, '$.type') = 'subagentStarted' WHERE NOT EXISTS (SELECT 1 FROM conversation_activity_facts again INDEXED BY conversation_activity_facts_by_child WHERE again.conversation_id = f.conversation_id AND again.run_id = f.run_id AND json_extract(again.payload, '$.type') = 'subagentStarted' AND again.cursor > f.cursor AND json_extract(again.payload, '$.childId') = json_extract(f.payload, '$.childId')) AND NOT EXISTS (SELECT 1 FROM conversation_activity_facts ended INDEXED BY conversation_activity_facts_by_child_work WHERE ended.conversation_id = f.conversation_id AND ended.run_id = f.run_id AND json_extract(ended.payload, '$.type') = 'workPhase' AND ended.cursor > f.cursor AND json_extract(ended.payload, '$.kind') = 'subagent' AND json_extract(ended.payload, '$.workId') = json_extract(f.payload, '$.childId') AND json_extract(ended.payload, '$.phase') IN ('done', 'failed', 'interrupted'))";
const OPEN_CHILD_TOOLS: &str = "SELECT f.cursor, f.payload FROM conversation_activity_facts f INDEXED BY conversation_activity_facts_by_type WHERE f.conversation_id = (SELECT r.conversation_id FROM runs r WHERE r.run_id = ?1) AND f.run_id = ?1 AND json_extract(f.payload, '$.type') = 'toolActivity' AND f.cursor > ?2 AND json_extract(f.payload, '$.activity.parentToolUseId') = ?3 AND json_extract(f.payload, '$.activity.phase') IN ('started', 'waitingPermission') AND NOT EXISTS (SELECT 1 FROM conversation_activity_facts g INDEXED BY conversation_activity_facts_by_tool WHERE g.conversation_id = f.conversation_id AND g.cursor > f.cursor AND json_extract(g.payload, '$.type') = 'toolActivity' AND json_extract(g.payload, '$.activity.toolUseId') = json_extract(f.payload, '$.activity.toolUseId'))";
const OPEN_USER_COMMANDS: &str = "SELECT COUNT(*) FROM runs r CROSS JOIN conversation_activity_facts f INDEXED BY conversation_activity_facts_by_type ON f.conversation_id = r.conversation_id AND f.run_id = r.run_id AND json_extract(f.payload, '$.type') = 'userCommand' AND f.cursor > (SELECT epoch_floor FROM host_state WHERE singleton = 1) WHERE r.conversation_id = ?1 AND json_extract(f.payload, '$.phase') = 'running' AND NOT EXISTS (SELECT 1 FROM conversation_activity_facts g INDEXED BY conversation_activity_facts_by_type WHERE g.conversation_id = f.conversation_id AND g.run_id = f.run_id AND json_extract(g.payload, '$.type') = 'userCommand' AND g.cursor > f.cursor AND json_extract(g.payload, '$.commandId') = json_extract(f.payload, '$.commandId'))";
pub(super) const ENDED: &str = "SELECT ended.cursor, ended.recorded_at_unix_ms FROM conversation_activity_facts f INDEXED BY conversation_activity_facts_by_background CROSS JOIN conversation_activity_facts ended ON ended.conversation_id = f.conversation_id AND json_extract(ended.payload, '$.activity.toolUseId') = json_extract(f.payload, '$.activity.toolUseId') WHERE f.conversation_id = ?1 AND f.cursor > (SELECT epoch_floor FROM host_state WHERE singleton = 1) AND json_extract(f.payload, '$.type') = 'toolActivity' AND json_extract(f.payload, '$.activity.phase') = 'background' AND json_extract(ended.payload, '$.type') = 'toolActivity' AND json_extract(ended.payload, '$.activity.phase') <> 'background' AND ended.cursor > f.cursor";
const RUN: &str = " AND f.conversation_id = (SELECT r.conversation_id FROM runs r WHERE r.run_id = ?1) AND f.run_id = ?1 AND f.cursor > ?2";
const AGENT_TOOLS: [&str; 2] = ["agent", "task"];

pub(super) enum Scope<'a> {
    Run(&'a str),
    Conversation(&'a str),
}

fn open_tools(
    connection: &Connection,
    scope: &Scope<'_>,
) -> Result<Vec<(u64, ConversationActivityFact)>, LedgerError> {
    match scope {
        Scope::Run(run_id) => open(connection, &format!("{OPEN}{RUN}"), &[run_id]),
        Scope::Conversation(conversation_id) => open(
            connection,
            &format!("{OPEN} AND f.conversation_id = ?1 AND f.cursor > ?2"),
            &[conversation_id],
        ),
    }
}

fn open_children(
    connection: &Connection,
    scope: &Scope<'_>,
) -> Result<Vec<(u64, ConversationActivityFact)>, LedgerError> {
    match scope {
        Scope::Run(run_id) => open(
            connection,
            &format!("{OPEN_CHILDREN} AND r.run_id = ?1 AND f.cursor > ?2"),
            &[run_id],
        ),
        Scope::Conversation(conversation_id) => open(
            connection,
            &format!("{OPEN_CHILDREN} AND r.conversation_id = ?1 AND f.cursor > ?2"),
            &[conversation_id],
        ),
    }
}

fn open(
    connection: &Connection,
    query: &str,
    owners: &[&str],
) -> Result<Vec<(u64, ConversationActivityFact)>, LedgerError> {
    let since =
        i64::try_from(super::liveness::floor(connection)?).map_err(queries::storage_error)?;
    let mut values: Vec<Value> = owners
        .iter()
        .map(|owner| Value::from((*owner).to_owned()))
        .collect();
    values.insert(1, Value::from(since));
    let mut statement = connection
        .prepare_cached(&format!("{query} ORDER BY f.cursor"))
        .map_err(queries::storage_error)?;
    statement
        .query_map(params_from_iter(values), |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(queries::storage_error)?
        .map(|row| {
            let (cursor, payload) = row.map_err(queries::storage_error)?;
            Ok((
                cursor,
                serde_json::from_str(&payload).map_err(queries::storage_error)?,
            ))
        })
        .collect()
}

pub(super) fn any_open(connection: &Connection, scope: &Scope<'_>) -> Result<bool, LedgerError> {
    Ok(!open_tools(connection, scope)?.is_empty())
}

#[derive(Debug, Default)]
struct LiveWork {
    commands: u32,
    children: u32,
}

fn live_work(connection: &Connection, conversation_id: &str) -> Result<LiveWork, LedgerError> {
    let scope = Scope::Conversation(conversation_id);
    let mut live = LiveWork::default();
    let mut launched_by = Vec::new();
    for (_, fact) in open_children(connection, &scope)? {
        if let ConversationActivityFact::SubagentStarted {
            parent_tool_use_id, ..
        } = fact
        {
            live.children += 1;
            launched_by.push(parent_tool_use_id);
        }
    }
    for (_, fact) in open_tools(connection, &scope)? {
        let ConversationActivityFact::ToolActivity { activity, .. } = fact else {
            continue;
        };
        if !AGENT_TOOLS
            .iter()
            .any(|name| activity.tool_name.eq_ignore_ascii_case(name))
        {
            live.commands += 1;
        } else if !launched_by.contains(&activity.tool_use_id) {
            live.children += 1;
        }
    }
    Ok(live)
}

pub(super) fn any_child_open(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    Ok(live_work(connection, conversation_id)?.children > 0)
}

pub(super) fn running(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<AgentChatBackgroundWork>, LedgerError> {
    let live = live_work(connection, conversation_id)?;
    let user_commands: u32 = first_row(connection, OPEN_USER_COMMANDS, [conversation_id], |row| {
        row.get(0)
    })?
    .unwrap_or_default();
    let work = AgentChatBackgroundWork {
        commands: live.commands + user_commands,
        sub_agents: live.children,
    };
    Ok((work != AgentChatBackgroundWork::default()).then_some(work))
}

pub(super) fn end(
    transaction: &Transaction<'_>,
    scope: &Scope<'_>,
    phase: &ToolPhase,
) -> Result<(), LedgerError> {
    let children = open_children(transaction, scope)?;
    let mut open_work = open_tools(transaction, scope)?;
    let launches = children
        .iter()
        .filter_map(|(_, child)| match child {
            ConversationActivityFact::SubagentStarted {
                scope,
                parent_tool_use_id,
                ..
            } => Some([scope.run_id.as_str(), parent_tool_use_id.as_str()]),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    for launch in launches {
        open_work.extend(open(transaction, OPEN_CHILD_TOOLS, &launch)?);
    }
    open_work.extend(children);
    for (started_cursor, fact) in open_work {
        let ended = match fact {
            ConversationActivityFact::ToolActivity { scope, activity } => {
                ConversationActivityFact::ToolActivity {
                    scope,
                    activity: ToolActivity {
                        phase: phase.clone(),
                        input: None,
                        output_digest: None,
                        ..activity
                    },
                }
            }
            ConversationActivityFact::SubagentStarted {
                scope, child_id, ..
            } => {
                super::pending_permission_ledger::settle_for_child(
                    transaction,
                    &scope.conversation_id,
                    &scope.run_id,
                    &child_id,
                )?;
                ConversationActivityFact::WorkPhase {
                    scope,
                    work_id: child_id,
                    kind: ActivityWorkKind::Subagent,
                    phase: WorkPhase::Interrupted,
                }
            }
            _ => continue,
        };
        append_end(transaction, started_cursor, ended)?;
    }
    Ok(())
}

fn append_end(
    transaction: &Transaction<'_>,
    started_cursor: u64,
    ended: ConversationActivityFact,
) -> Result<(), LedgerError> {
    let ended = gent_core::with_activity_cursor(ended, 0);
    let scope = ended.scope();
    let event = queries::append_event(
        transaction,
        &Event {
            cursor: 0,
            event_id: format!("agent-chat-background-ended:{started_cursor}"),
            receipt_id: ReceiptId(format!("agentChatBackgroundEnded:{}", scope.run_id)),
            host_epoch: scope.host_epoch,
            kind: "providerActivity".into(),
            payload: serde_json::json!({
                "conversationId": scope.conversation_id,
                "runId": scope.run_id,
                "turnId": scope.turn_id,
                "activity": ended,
            }),
        },
    )?;
    conversation_activity_ledger::append(
        transaction,
        &gent_core::with_activity_cursor(ended, event.cursor),
    )
}

#[cfg(test)]
#[path = "background_tools_plan_tests.rs"]
mod plan_tests;
