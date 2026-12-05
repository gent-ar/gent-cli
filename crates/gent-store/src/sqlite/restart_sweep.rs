use std::collections::{HashMap, HashSet};

use gent_ports::LedgerError;
use gent_types::{ConversationActivityFact, Event, HostEpoch, ReceiptId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::queries::{self, storage_error};

pub(super) const LAST_SWEEP: &str = "SELECT cursor, json_extract(payload, '$.projectionCursor'), json_extract(payload, '$.activityRowid') FROM events WHERE kind = 'agentChatRestartSweep' ORDER BY cursor DESC LIMIT 1";
pub(super) const SWEPT_ACTIVITY: &str = "SELECT cursor, json_extract(payload, '$.activity.type'), json_extract(payload, '$.activity.runId'), json_extract(payload, '$.activity.turnId'), json_extract(payload, '$.activity.hostEpoch'), coalesce(json_extract(payload, '$.activity.activity.toolUseId'), json_extract(payload, '$.activity.childId'), json_extract(payload, '$.activity.workId')), coalesce(json_extract(payload, '$.activity.activity.phase'), json_extract(payload, '$.activity.phase')), json_extract(payload, '$.activity.kind') FROM agent_chat_projection_events INDEXED BY agent_chat_projection_events_by_activity_type WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') IN ('toolActivity', 'subagentStarted', 'workPhase') AND cursor > ?2 ORDER BY cursor";
const SWEPT_FACT: &str = "SELECT payload FROM agent_chat_projection_events WHERE cursor = ?1";
const CONVERSATIONS: &str =
    "SELECT conversation_id FROM agent_chat_conversations ORDER BY conversation_id";
const SWEEP_KIND: &str = "agentChatRestartSweep";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Swept {
    pub(super) event_cursor: u64,
    pub(super) projection_cursor: u64,
    pub(super) activity_rowid: u64,
}

pub(super) fn since(connection: &Connection) -> Result<Swept, LedgerError> {
    connection
        .query_row(LAST_SWEEP, [], |row| {
            Ok(Swept {
                event_cursor: row.get(0)?,
                projection_cursor: row.get(1)?,
                activity_rowid: row.get(2)?,
            })
        })
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(storage_error)
}

pub(super) fn open_activity(
    transaction: &Transaction<'_>,
    after_projection_cursor: u64,
    host_epoch: HostEpoch,
) -> Result<(Vec<ConversationActivityFact>, Vec<ConversationActivityFact>), LedgerError> {
    let conversations = transaction
        .prepare_cached(CONVERSATIONS)
        .map_err(storage_error)?
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    let mut statement = transaction
        .prepare_cached(SWEPT_ACTIVITY)
        .map_err(storage_error)?;
    let mut fact = transaction
        .prepare_cached(SWEPT_FACT)
        .map_err(storage_error)?;
    let (mut tools, mut children) = (Vec::new(), Vec::new());
    for conversation in conversations {
        let mut latest = HashMap::new();
        let mut started = HashMap::new();
        let mut ended = HashSet::new();
        let rows = statement
            .query_map(params![conversation, after_projection_cursor], |row| {
                Ok(SweptFact {
                    cursor: row.get(0)?,
                    kind: row.get(1)?,
                    run_id: row.get(2)?,
                    turn_id: row.get(3)?,
                    host_epoch: row.get(4)?,
                    id: row.get(5)?,
                    phase: row.get(6)?,
                    work_kind: row.get(7)?,
                })
            })
            .map_err(storage_error)?;
        for row in rows {
            let row = row.map_err(storage_error)?;
            let open = row.host_epoch < host_epoch.0;
            match row.kind.as_str() {
                "toolActivity" => {
                    let live = open
                        && matches!(
                            row.phase.as_deref(),
                            Some("started" | "waitingPermission" | "background")
                        );
                    latest.insert((row.id, row.turn_id), (row.cursor, live));
                }
                "subagentStarted" => {
                    started
                        .entry((row.run_id, row.id))
                        .or_insert((row.cursor, open));
                }
                _ if row.work_kind.as_deref() == Some("subagent")
                    && matches!(
                        row.phase.as_deref(),
                        Some("done" | "failed" | "interrupted")
                    ) =>
                {
                    ended.insert((row.run_id, row.id));
                }
                _ => {}
            }
        }
        for (cursor, _) in latest.into_values().filter(|(_, live)| *live) {
            tools.push(swept_fact(&mut fact, cursor)?);
        }
        for (_, (cursor, _)) in started
            .into_iter()
            .filter(|(key, (_, open))| *open && !ended.contains(key))
        {
            children.push(swept_fact(&mut fact, cursor)?);
        }
    }
    tools.sort_by_key(|fact| fact.scope().cursor);
    children.sort_by_key(|fact| fact.scope().cursor);
    Ok((tools, children))
}

struct SweptFact {
    cursor: u64,
    kind: String,
    run_id: String,
    turn_id: String,
    host_epoch: u64,
    id: String,
    phase: Option<String>,
    work_kind: Option<String>,
}

fn swept_fact(
    statement: &mut rusqlite::CachedStatement<'_>,
    cursor: u64,
) -> Result<ConversationActivityFact, LedgerError> {
    let payload: String = statement
        .query_row([cursor], |row| row.get(0))
        .map_err(storage_error)?;
    let mut payload: serde_json::Value = serde_json::from_str(&payload).map_err(storage_error)?;
    serde_json::from_value(payload["activity"].take()).map_err(storage_error)
}

pub(super) fn mark(
    transaction: &Transaction<'_>,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let event_id = format!("agent-chat-restart-sweep:{}", host_epoch.0);
    if queries::find_event(transaction, &event_id)?.is_some() {
        return Ok(());
    }
    let (projection_cursor, activity_rowid): (u64, u64) = transaction
        .query_row(
            "SELECT (SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events), (SELECT COALESCE(MAX(rowid), 0) FROM conversation_activity_facts)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(storage_error)?;
    queries::append_event(
        transaction,
        &Event {
            cursor: 0,
            event_id,
            receipt_id: ReceiptId(format!("{SWEEP_KIND}:{}", host_epoch.0)),
            host_epoch,
            kind: SWEEP_KIND.into(),
            payload: serde_json::json!({ "projectionCursor": projection_cursor, "activityRowid": activity_rowid }),
        },
    )
    .map(|_| ())
}

#[cfg(test)]
#[path = "restart_sweep_plan_tests.rs"]
mod plan_tests;
