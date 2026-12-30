use gent_ports::LedgerError;
use gent_types::ConversationActivityFact;
use rusqlite::{Connection, Transaction, params};

use crate::sqlite::hidden_turns::visible_turn;
use crate::sqlite::queries::storage_error;

const SHOWN: &str = concat!(
    "SELECT 1 FROM agent_chat_edited_files e WHERE e.conversation_id = ?1 AND e.run_id = ?2 AND e.path = ?3 AND ",
    visible_turn!("e.turn_id")
);
const LISTED: &str = concat!(
    "SELECT e.path FROM agent_chat_edited_files e WHERE e.conversation_id = ?1 AND e.run_id = ?2 AND ",
    visible_turn!("e.turn_id"),
    " GROUP BY e.path ORDER BY MAX(e.cursor) DESC, e.path LIMIT ?3"
);

const MAX_LISTED: u16 = 50;

pub(in crate::sqlite) fn record(
    transaction: &Transaction<'_>,
    fact: &ConversationActivityFact,
    cursor: u64,
) -> Result<(), LedgerError> {
    let ConversationActivityFact::ToolActivity { scope, activity } = fact else {
        return Ok(());
    };
    let mut added = false;
    for path in activity.edited_files() {
        let key = params![scope.conversation_id, scope.run_id, path];
        let shown = transaction
            .prepare_cached(SHOWN)
            .and_then(|mut query| query.exists(key))
            .map_err(storage_error)?;
        transaction
            .prepare_cached("INSERT OR IGNORE INTO agent_chat_edited_files (conversation_id, run_id, turn_id, path, cursor) VALUES (?1, ?2, ?3, ?4, ?5)")
            .and_then(|mut insert| {
                insert.execute(params![scope.conversation_id, scope.run_id, scope.turn_id, path, cursor])
            })
            .map_err(storage_error)?;
        added |= !shown;
    }
    if !added {
        return Ok(());
    }
    crate::sqlite::agent_chat_projection_ledger::append_summary(
        transaction,
        &scope.conversation_id,
        &format!("edited:{}:{cursor}", scope.run_id),
    )
}

pub(in crate::sqlite) fn current(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    root: Option<&str>,
) -> Result<Vec<String>, LedgerError> {
    connection
        .prepare_cached(LISTED)
        .map_err(storage_error)?
        .query_map(params![conversation_id, run_id, MAX_LISTED], |row| {
            row.get::<_, String>(0)
        })
        .map_err(storage_error)?
        .map(|path| path.map(|path| relative(&path, root)))
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn relative(path: &str, root: Option<&str>) -> String {
    let slashed = |text: &str| {
        let text = text.replace('\\', "/");
        text.strip_prefix("//?/")
            .map_or(text.clone(), str::to_owned)
    };
    let full = slashed(path);
    root.map(|root| slashed(root).trim_end_matches('/').to_owned())
        .and_then(|root| {
            let head = full.get(..root.len())?;
            let same = if cfg!(windows) {
                head.eq_ignore_ascii_case(&root)
            } else {
                head == root
            };
            same.then(|| full[root.len()..].strip_prefix('/'))
                .flatten()
                .filter(|rest| !rest.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| path.to_owned())
}

#[cfg(test)]
#[path = "edited_files_tests.rs"]
mod tests;
