use std::collections::BTreeSet;

use gent_core::TaskList;
use gent_ports::LedgerError;
use gent_types::{
    AgentChatOpenTasks, AgentChatRunId, CarriedTask, CarriedTo, ConversationReference,
};
use rusqlite::{Connection, Transaction, params};

use crate::sqlite::SqliteLedger;
use crate::sqlite::agent_chat_archive::is_removed;
use crate::sqlite::agent_chat_read_ledger::metadata;
use crate::sqlite::cached_statements::first_row;
use crate::sqlite::hidden_turns::visible_turn;
use crate::sqlite::queries::storage_error;
use crate::sqlite::transcript_settlement::last_turn;
use records::{held, incoming, outgoing, take_named};

#[path = "carry_over_records.rs"]
mod records;

const TARGET: &str = "SELECT t.run_id FROM agent_chat_carry_overs c JOIN turns t ON t.turn_id = c.turn_id WHERE c.target_conversation_id = ?1";
const LIST_CHANGES: &str = concat!(
    "SELECT t.projection_cursor FROM agent_chat_task_facts t WHERE t.conversation_id = ?1 AND t.projection_cursor > ?2 AND t.kind IN ('snapshot', 'create') AND ",
    visible_turn!("t.turn_id")
);
const READABLE: &str = "
    WITH RECURSIVE readable(conversation_id) AS (
        SELECT ?1
        UNION
        SELECT above.conversation_id FROM readable r JOIN (
            SELECT child_conversation_id AS below, parent_conversation_id AS conversation_id FROM agent_chat_conversation_links
            UNION ALL
            SELECT target_conversation_id, source_conversation_id FROM agent_chat_carry_overs
        ) above ON above.below = r.conversation_id
    )
    SELECT EXISTS(SELECT 1 FROM readable WHERE conversation_id = ?2)";

pub(in crate::sqlite) struct ConversationTasks {
    pub(in crate::sqlite) open: Option<AgentChatOpenTasks>,
    pub(in crate::sqlite) carried_to: Option<CarriedTo>,
    pub(in crate::sqlite) carried_from: Option<ConversationReference>,
}

pub(in crate::sqlite) struct Uncarried {
    list: TaskList,
    pub(in crate::sqlite) carried_to: Option<Destination>,
}

pub(in crate::sqlite) struct Destination {
    target: String,
    turn_id: String,
}

impl Uncarried {
    pub(in crate::sqlite) fn tasks(&self) -> Vec<CarriedTask> {
        self.list.open()
    }
}

impl SqliteLedger {
    pub fn carried_from(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationReference>, LedgerError> {
        origin(&*self.read()?, conversation_id)
    }

    pub fn conversation_history_readable(
        &self,
        from: &str,
        target: &str,
    ) -> Result<bool, LedgerError> {
        self.read()?
            .query_row(READABLE, [from, target], |row| row.get(0))
            .map_err(storage_error)
    }
}

pub(in crate::sqlite) fn read(
    connection: &Connection,
    conversation_id: &str,
) -> Result<ConversationTasks, LedgerError> {
    let uncarried = uncarried(connection, conversation_id)?;
    Ok(ConversationTasks {
        open: uncarried.list.summary(),
        carried_to: uncarried
            .carried_to
            .map(|to| {
                Ok(CarriedTo {
                    title: metadata(connection, &to.target, "title")?,
                    conversation_id: to.target,
                    moved: last_turn::precedes(connection, conversation_id, &to.turn_id)?,
                })
            })
            .transpose()?,
        carried_from: origin(connection, conversation_id)?,
    })
}

pub(in crate::sqlite) fn uncarried(
    connection: &Connection,
    source: &str,
) -> Result<Uncarried, LedgerError> {
    let mut list = list(connection, source)?;
    let mut carried_to = None;
    for record in outgoing(connection, source)? {
        let Some(mut held) = held(connection, &record)? else {
            continue;
        };
        let mut carried = record.matched;
        carried.retain(|task| {
            let index = held.tasks.iter().position(|held| held == task);
            index.map(|index| held.tasks.remove(index)).is_some()
        });
        list = list.without(&carried);
        carried_to.get_or_insert(Destination {
            target: held.by,
            turn_id: record.turn_id,
        });
    }
    Ok(Uncarried { list, carried_to })
}

pub(in crate::sqlite) fn target_run(
    connection: &Connection,
    target: &str,
) -> Result<Option<AgentChatRunId>, LedgerError> {
    first_row(connection, TARGET, [target], |row| {
        row.get(0).map(AgentChatRunId)
    })
}

pub(in crate::sqlite) fn latest(
    connection: &Connection,
    source: &str,
) -> Result<Option<String>, LedgerError> {
    let newest = outgoing(connection, source)?.into_iter().next();
    Ok(uncarried(connection, source)?
        .carried_to
        .map(|to| to.target)
        .or(newest.map(|record| record.target)))
}

pub(in crate::sqlite) fn record(
    transaction: &Transaction<'_>,
    source: &str,
    target: &str,
    turn_id: &str,
    tasks: &[CarriedTask],
) -> Result<(), LedgerError> {
    let tasks = serde_json::to_string(tasks).map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO agent_chat_carry_overs (source_conversation_id, target_conversation_id, turn_id, tasks_json, matched_json) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![source, target, turn_id, tasks],
        )
        .map(|_| ())
        .map_err(storage_error)
}

pub(in crate::sqlite) fn release(
    transaction: &Transaction<'_>,
    source: &str,
) -> Result<(), LedgerError> {
    let records = outgoing(transaction, source)?;
    if records.is_empty() {
        return Ok(());
    }
    let mut list = list(transaction, source)?;
    for record in records {
        let kept = list.still_carried(record.matched);
        records::save_matched(transaction, &record.target, &kept)?;
    }
    Ok(())
}

pub(in crate::sqlite) fn rematch(
    transaction: &Transaction<'_>,
    source: &str,
) -> Result<(), LedgerError> {
    let mut records = outgoing(transaction, source)?;
    let Some(first) = records.iter().map(|record| record.cursor).min() else {
        return Ok(());
    };
    let mut points = list_changes(transaction, source, first)?;
    points.extend(records.iter().map(|record| record.cursor));
    for record in &mut records {
        record.matched = record.tasks.clone();
    }
    for point in points {
        let mut list = list_through(transaction, source, point)?;
        for record in records.iter_mut().filter(|record| record.cursor <= point) {
            record.matched = list.still_carried(std::mem::take(&mut record.matched));
        }
    }
    for record in records {
        records::save_matched(transaction, &record.target, &record.matched)?;
    }
    Ok(())
}

fn list_changes(
    connection: &Connection,
    conversation_id: &str,
    after: i64,
) -> Result<BTreeSet<i64>, LedgerError> {
    connection
        .prepare_cached(LIST_CHANGES)
        .map_err(storage_error)?
        .query_map(params![conversation_id, after], |row| row.get(0))
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn list(connection: &Connection, conversation_id: &str) -> Result<TaskList, LedgerError> {
    list_through(connection, conversation_id, i64::MAX - 1)
}

fn list_through(
    connection: &Connection,
    conversation_id: &str,
    cursor: i64,
) -> Result<TaskList, LedgerError> {
    let facts = super::before(connection, conversation_id, cursor.unsigned_abs() + 1)?;
    if !facts.is_empty() {
        return Ok(TaskList::current(&facts));
    }
    Ok(incoming(connection, conversation_id)?
        .filter(|record| record.in_force)
        .map_or_else(TaskList::default, |record| {
            TaskList::inherited(record.tasks)
        }))
}

fn origin(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<ConversationReference>, LedgerError> {
    let Some(mut record) = incoming(connection, conversation_id)?.filter(|record| record.in_force)
    else {
        return Ok(None);
    };
    while is_removed(connection, &record.source)? {
        let Some(mut above) = incoming(connection, &record.source)? else {
            return Ok(None);
        };
        above.tasks = take_named(&mut above.tasks, &record.tasks);
        if above.tasks.is_empty() {
            return Ok(None);
        }
        record = above;
    }
    reference(connection, record.source).map(Some)
}

fn reference(
    connection: &Connection,
    conversation_id: String,
) -> Result<ConversationReference, LedgerError> {
    Ok(ConversationReference {
        title: metadata(connection, &conversation_id, "title")?,
        conversation_id,
    })
}

#[cfg(test)]
#[path = "carry_overs_tests.rs"]
mod tests;
