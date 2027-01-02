use gent_ports::LedgerError;
use gent_types::CarriedTask;
use rusqlite::{Connection, params};

use crate::sqlite::hidden_turns::visible_turn;
use crate::sqlite::queries::storage_error;

macro_rules! records {
    ($side:literal) => {
        concat!(
            "SELECT c.source_conversation_id, c.target_conversation_id, c.turn_id, c.tasks_json, c.matched_json, t.phase <> 'cancelled' AND NOT EXISTS (SELECT 1 FROM archived_conversations a WHERE a.conversation_id = c.target_conversation_id) AND ",
            visible_turn!("c.turn_id"),
            ", COALESCE((SELECT MIN(p.cursor) FROM agent_chat_projection_events p WHERE p.conversation_id = c.target_conversation_id), 0) FROM agent_chat_carry_overs c JOIN turns t ON t.turn_id = c.turn_id WHERE c.",
            $side,
            " = ?1 ORDER BY c.rowid DESC"
        )
    };
}

pub(super) struct CarryOver {
    pub(super) source: String,
    pub(super) target: String,
    pub(super) turn_id: String,
    pub(super) tasks: Vec<CarriedTask>,
    pub(super) matched: Vec<CarriedTask>,
    pub(super) in_force: bool,
    pub(super) cursor: i64,
}

pub(super) struct Held {
    pub(super) by: String,
    pub(super) tasks: Vec<CarriedTask>,
}

pub(super) fn outgoing(
    connection: &Connection,
    source: &str,
) -> Result<Vec<CarryOver>, LedgerError> {
    read(connection, records!("source_conversation_id"), source)
}

pub(super) fn incoming(
    connection: &Connection,
    target: &str,
) -> Result<Option<CarryOver>, LedgerError> {
    Ok(read(connection, records!("target_conversation_id"), target)?.pop())
}

pub(super) fn held(
    connection: &Connection,
    record: &CarryOver,
) -> Result<Option<Held>, LedgerError> {
    if record.in_force {
        return Ok(Some(Held {
            by: record.target.clone(),
            tasks: record.tasks.clone(),
        }));
    }
    let mut left = record.tasks.clone();
    let mut found: Option<Held> = None;
    for onward in outgoing(connection, &record.target)? {
        let Some(further) = held(connection, &onward)? else {
            continue;
        };
        let passed = take_named(&mut left, &further.tasks);
        if passed.is_empty() {
            continue;
        }
        found
            .get_or_insert_with(|| Held {
                by: further.by,
                tasks: Vec::new(),
            })
            .tasks
            .extend(passed);
    }
    Ok(found)
}

pub(super) fn take_named(left: &mut Vec<CarriedTask>, named: &[CarriedTask]) -> Vec<CarriedTask> {
    named
        .iter()
        .filter_map(|task| {
            let index = left.iter().position(|own| own.subject == task.subject)?;
            Some(left.remove(index))
        })
        .collect()
}

pub(super) fn save_matched(
    connection: &Connection,
    target: &str,
    matched: &[CarriedTask],
) -> Result<(), LedgerError> {
    connection
        .execute(
            "UPDATE agent_chat_carry_overs SET matched_json = ?2 WHERE target_conversation_id = ?1",
            params![
                target,
                serde_json::to_string(matched).map_err(storage_error)?
            ],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn read(
    connection: &Connection,
    query: &str,
    conversation_id: &str,
) -> Result<Vec<CarryOver>, LedgerError> {
    let rows = connection
        .prepare_cached(query)
        .map_err(storage_error)?
        .query_map([conversation_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    rows.into_iter()
        .map(
            |(source, target, turn_id, tasks, matched, in_force, cursor)| {
                Ok(CarryOver {
                    source,
                    target,
                    turn_id,
                    tasks: serde_json::from_str(&tasks).map_err(storage_error)?,
                    matched: serde_json::from_str(&matched).map_err(storage_error)?,
                    in_force,
                    cursor,
                })
            },
        )
        .collect()
}
