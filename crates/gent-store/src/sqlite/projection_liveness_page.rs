use std::collections::BTreeMap;

use gent_ports::LedgerError;
use rusqlite::{Connection, ToSql, params};

use super::super::queries::storage_error;

const COLUMNS: &str = "SELECT cursor, coalesce(json_extract(payload, '$.activity.runId'), json_extract(payload, '$.runId')), coalesce(json_extract(payload, '$.activity.turnId'), json_extract(payload, '$.turnId')), coalesce(json_extract(payload, '$.activity.type'), json_extract(payload, '$.lifecycle.event.type'), json_extract(payload, '$.lifecycle.signal.type')), coalesce(json_extract(payload, '$.activity.activity.toolUseId'), json_extract(payload, '$.activity.childId'), json_extract(payload, '$.activity.decisionId'), json_extract(payload, '$.activity.messageId'), json_extract(payload, '$.activity.childConversationId'), json_extract(payload, '$.lifecycle.event.child_id'), json_extract(payload, '$.lifecycle.signal.child_id'), json_extract(payload, '$.lifecycle.event.command_id'), json_extract(payload, '$.lifecycle.signal.command_id'), json_extract(payload, '$.activity.commandId')), json_extract(payload, '$.activity.receiptId'), json_extract(payload, '$.activity.hostEpoch'), json_extract(payload, '$.activity.phase') FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind IN ('activity', 'lifecycle', 'transcript')";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Item {
    Tool,
    Subagent,
    Decision,
    Steer,
    Linked,
    LifecycleChild,
    LifecycleCommand,
    UserCommand,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Opened {
    pub(super) cursor: u64,
    pub(super) run_id: String,
    pub(super) turn_id: Option<String>,
    pub(super) receipt_id: Option<String>,
    pub(super) epoch: u64,
    pub(super) phase: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct Page {
    pub(super) turns: BTreeMap<String, String>,
    pub(super) items: BTreeMap<(Item, String), Opened>,
}

pub(super) fn opened(
    connection: &Connection,
    conversation_id: &str,
    from: u64,
    through: u64,
    carried: &[u64],
) -> Result<Page, LedgerError> {
    let mut page = Page::default();
    if !carried.is_empty() {
        let carried = serde_json::to_string(carried).map_err(storage_error)?;
        collect(
            connection,
            &format!("{COLUMNS} AND cursor IN (SELECT value FROM json_each(?2)) ORDER BY cursor"),
            params![conversation_id, carried],
            &mut page,
        )?;
    }
    if from <= through {
        collect(
            connection,
            &format!("{COLUMNS} AND cursor >= ?2 AND cursor <= ?3 ORDER BY cursor"),
            params![conversation_id, from, through],
            &mut page,
        )?;
    }
    Ok(page)
}

fn collect(
    connection: &Connection,
    query: &str,
    parameters: &[&dyn ToSql],
    page: &mut Page,
) -> Result<(), LedgerError> {
    let mut statement = connection.prepare_cached(query).map_err(storage_error)?;
    let mut rows = statement.query(parameters).map_err(storage_error)?;
    while let Some(row) = rows.next().map_err(storage_error)? {
        let cursor: u64 = row.get(0).map_err(storage_error)?;
        let Some(run_id) = row.get::<_, Option<String>>(1).map_err(storage_error)? else {
            continue;
        };
        let turn_id: Option<String> = row.get(2).map_err(storage_error)?;
        if let Some(turn_id) = &turn_id {
            page.turns
                .entry(turn_id.clone())
                .or_insert_with(|| run_id.clone());
        }
        let kind = row.get::<_, Option<String>>(3).map_err(storage_error)?;
        let item = match kind.as_deref() {
            Some("toolActivity") => Item::Tool,
            Some("subagentStarted") => Item::Subagent,
            Some("decisionPending") => Item::Decision,
            Some("promptSteerRequested") => Item::Steer,
            Some("linkedConversationState") => Item::Linked,
            Some("childStarted" | "childPhase") => Item::LifecycleChild,
            Some("commandPhase") => Item::LifecycleCommand,
            Some("userCommand") => Item::UserCommand,
            _ => continue,
        };
        let Some(id) = row.get::<_, Option<String>>(4).map_err(storage_error)? else {
            continue;
        };
        let opened = Opened {
            cursor,
            run_id,
            turn_id,
            receipt_id: row.get(5).map_err(storage_error)?,
            epoch: row
                .get::<_, Option<u64>>(6)
                .map_err(storage_error)?
                .unwrap_or(0),
            phase: row.get(7).map_err(storage_error)?,
        };
        match item {
            Item::Linked | Item::Steer => {
                page.items.insert((item, id), opened);
            }
            _ => {
                page.items.entry((item, id)).or_insert(opened);
            }
        }
    }
    Ok(())
}
