use std::collections::BTreeSet;

use gent_ports::LedgerError;
use gent_types::{
    AgentChatProjectionEvent, ConversationTurnCursor, ConversationTurnCursorPage,
    MAX_PROJECTION_WINDOW_CARRY, MAX_TURN_CURSOR_PAGE, ProjectionWindowCarry, TurnRecord,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::agent_chat_projection_ledger::{COLUMNS, event};
use super::hidden_turns::{HiddenTurns, visible_turn};
use super::{SqliteLedger, queries::storage_error};
use floor::window_floor;

#[path = "projection_window_floor.rs"]
mod floor;
#[path = "projection_window_imported.rs"]
mod imported;

pub(super) fn carried_turns_queries() -> [String; 3] {
    [
        "SELECT turn_id FROM agent_chat_projection_turns WHERE conversation_id = ?1 AND last_projection_cursor >= ?2 AND first_projection_cursor < ?2 AND turn_id NOT GLOB 'historical-import:*'".into(),
        format!(
            "SELECT t.turn_id FROM turns t WHERE t.conversation_id = ?1 AND {} AND ?2 > 0",
            super::liveness::turn_open("t")
        ),
        format!(
            "SELECT json_extract(p.binding_json, '$.turnId') FROM pending_provider_permissions p WHERE p.conversation_id = ?1 AND {} AND ?2 > 0",
            super::liveness::permission_live("p")
        ),
    ]
}
pub(super) const CONVERSATION_RUNS: &str =
    "SELECT run_id FROM runs WHERE conversation_id = ?1 AND ?2 > 0";
pub(super) const TURN_CURSOR_PAGE: &str = "SELECT turn_id, run_id, first_projection_cursor, first_transcript_cursor, first_activity_cursor FROM agent_chat_projection_turns WHERE conversation_id = ?1 AND first_projection_cursor < ?2 ORDER BY first_projection_cursor DESC LIMIT ?3";
pub(super) const WINDOW_BUDGET: &str = "SELECT cursor, length(CAST(payload AS BLOB)) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND cursor < ?2 ORDER BY cursor DESC LIMIT ?3";
pub(super) const TURN_FACT_COUNT: &str = "SELECT count(*) FROM (SELECT 1 FROM agent_chat_projection_events WHERE conversation_id = ?1 AND json_extract(payload, '$.turnId') = ?2 AND cursor < ?3 LIMIT ?4)";
pub(super) const TURN_FACTS: &str = "WHERE conversation_id = ?1 AND json_extract(payload, '$.turnId') = ?2 AND cursor < ?3 ORDER BY cursor LIMIT ?4";
const OVER_CARRY: usize = MAX_PROJECTION_WINDOW_CARRY + 1;
pub(super) const LATEST_ACTIVITY: &str = "WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = ?2 AND cursor < ?3 ORDER BY cursor DESC LIMIT ?4";
pub(super) const LATEST_SUMMARY: &str =
    "WHERE conversation_id = ?1 AND kind = 'summary' AND cursor < ?2 ORDER BY cursor DESC LIMIT 1";
pub(super) const LATEST_CHILD_STATES: &str = "WHERE cursor IN (SELECT MAX(cursor) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'linkedConversationState' AND cursor < ?2 GROUP BY json_extract(payload, '$.activity.childConversationId') ORDER BY MAX(cursor) DESC LIMIT ?3) ORDER BY cursor";
const UNLIMITED: i64 = -1;
const MAX_CARRIED_CHILD_STATES: u32 = 256;
const LATEST_TYPES: [(&str, usize); 6] = [
    ("checkpointRestored", 1),
    ("goalUpdated", 1),
    ("planUpdated", 1),
    ("conversationCreated", 256),
    ("createdByConversation", 1),
    ("sideQuestionSettled", 32),
];

impl SqliteLedger {
    pub fn conversation_turn_cursors(
        &self,
        conversation_id: &str,
        before_cursor: Option<u64>,
        limit: u16,
    ) -> Result<ConversationTurnCursorPage, LedgerError> {
        if limit == 0 || limit > MAX_TURN_CURSOR_PAGE {
            return Err(LedgerError::Invariant(
                "turn cursor page limit is out of range".into(),
            ));
        }
        let connection = self.read()?;
        let hidden = HiddenTurns::load(&connection, conversation_id)?;
        let mut statement = connection
            .prepare_cached(TURN_CURSOR_PAGE)
            .map_err(storage_error)?;
        let before =
            before_cursor.map_or(i64::MAX, |cursor| i64::try_from(cursor).unwrap_or(i64::MAX));
        let rows = statement
            .query_map(params![conversation_id, before, UNLIMITED], |row| {
                Ok(ConversationTurnCursor {
                    turn_id: row.get(0)?,
                    run_id: row.get(1)?,
                    first_projection_cursor: row.get(2)?,
                    first_transcript_cursor: row.get(3)?,
                    first_activity_cursor: row.get(4)?,
                })
            })
            .map_err(storage_error)?
            .filter(|row| {
                row.as_ref()
                    .map_or(true, |turn| hidden.shows_turn(&turn.turn_id))
            });
        let mut turns = Vec::new();
        for turn in rows.take(usize::from(limit)) {
            let turn = turn.map_err(storage_error)?;
            turns.extend(imported::questions(
                &connection,
                conversation_id,
                &turn,
                before,
            )?);
            turns.push(turn);
        }
        drop(statement);
        turns.truncate(usize::from(limit));
        let full = turns.len() == usize::from(limit);
        let floor = window_floor(&connection, conversation_id, before)?;
        let fits = turns
            .iter()
            .skip(1)
            .take_while(|turn| turn.first_projection_cursor >= floor)
            .count();
        let mut kept = fits + 1;
        while kept < turns.len()
            && !carry_fits(
                &connection,
                conversation_id,
                turns[kept - 1].first_projection_cursor,
            )?
        {
            kept += 1;
        }
        let capped = turns.len() > kept;
        turns.truncate(kept);
        Ok(ConversationTurnCursorPage {
            next_before_cursor: (full || capped)
                .then(|| turns.last().map(|turn| turn.first_projection_cursor))
                .flatten(),
            turns,
        })
    }

    pub fn projection_window_carry(
        &self,
        conversation_id: &str,
        from_cursor: u64,
    ) -> Result<ProjectionWindowCarry, LedgerError> {
        let connection = self.read()?;
        let turns = carried_turns(&connection, conversation_id, from_cursor)?;
        let mut events = Vec::new();
        for turn in &turns {
            events.extend(read(
                &connection,
                &format!("{COLUMNS} {TURN_FACTS}"),
                params![conversation_id, turn, from_cursor, OVER_CARRY],
            )?);
            if events.len() > MAX_PROJECTION_WINDOW_CARRY {
                return Err(oversized());
            }
        }
        let hidden = HiddenTurns::load(&connection, conversation_id)?;
        let mut latest = connection
            .prepare_cached(&format!("{COLUMNS} {LATEST_ACTIVITY}"))
            .map_err(storage_error)?;
        for (activity, limit) in LATEST_TYPES {
            events.extend(hidden.visible(
                &mut latest,
                params![conversation_id, activity, from_cursor, UNLIMITED],
                limit,
            )?);
        }
        events.extend(read(
            &connection,
            &format!("{COLUMNS} {LATEST_CHILD_STATES}"),
            params![conversation_id, from_cursor, MAX_CARRIED_CHILD_STATES],
        )?);
        events.extend(super::task_facts::carried(
            &connection,
            conversation_id,
            from_cursor,
        )?);
        events.extend(read(
            &connection,
            &format!("{COLUMNS} {LATEST_SUMMARY}"),
            params![conversation_id, from_cursor],
        )?);
        events.retain(|event| hidden.shows(event));
        events.sort_by_key(|event| event.cursor);
        events.dedup_by_key(|event| event.cursor);
        if events.len() > MAX_PROJECTION_WINDOW_CARRY {
            return Err(oversized());
        }
        super::historical_tool_output::project(&connection, &mut events)?;
        super::transcript_attachments::attach_to_projection(&connection, &mut events)?;
        Ok(ProjectionWindowCarry {
            last_turn: last_turn(&connection, conversation_id, from_cursor)?,
            events,
        })
    }
}

fn oversized() -> LedgerError {
    LedgerError::Invariant(
        "the projection window carries more facts than one read may return".into(),
    )
}

fn carried_turns(
    connection: &Connection,
    conversation_id: &str,
    from_cursor: u64,
) -> Result<BTreeSet<String>, LedgerError> {
    let mut turns = BTreeSet::new();
    for query in carried_turns_queries() {
        let mut statement = connection.prepare_cached(&query).map_err(storage_error)?;
        let rows = statement
            .query_map(params![conversation_id, from_cursor], |row| {
                row.get::<_, Option<String>>(0)
            })
            .map_err(storage_error)?;
        for row in rows {
            turns.extend(row.map_err(storage_error)?);
        }
    }
    let mut statement = connection
        .prepare_cached(CONVERSATION_RUNS)
        .map_err(storage_error)?;
    let runs = statement
        .query_map(params![conversation_id, from_cursor], |row| {
            row.get::<_, String>(0)
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    for run in runs {
        turns.extend(super::run_live_status::open_work_turns(connection, &run)?);
    }
    let hidden = HiddenTurns::load(connection, conversation_id)?;
    turns.retain(|turn| hidden.shows_turn(turn));
    Ok(turns)
}

fn carry_fits(
    connection: &Connection,
    conversation_id: &str,
    from_cursor: u64,
) -> Result<bool, LedgerError> {
    let mut statement = connection
        .prepare_cached(TURN_FACT_COUNT)
        .map_err(storage_error)?;
    let mut carried = LATEST_TYPES.iter().map(|(_, limit)| limit).sum::<usize>()
        + usize::try_from(MAX_CARRIED_CHILD_STATES).unwrap_or(usize::MAX)
        + super::task_facts::carried_cursors(connection, conversation_id, from_cursor)?.len()
        + 1;
    for turn in carried_turns(connection, conversation_id, from_cursor)? {
        carried += statement
            .query_row(
                params![conversation_id, turn, from_cursor, OVER_CARRY],
                |row| row.get::<_, usize>(0),
            )
            .map_err(storage_error)?;
        if carried > MAX_PROJECTION_WINDOW_CARRY {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read(
    connection: &Connection,
    query: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<AgentChatProjectionEvent>, LedgerError> {
    let mut statement = connection.prepare_cached(query).map_err(storage_error)?;
    statement
        .query_map(params, event)
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)
}

fn last_turn(
    connection: &Connection,
    conversation_id: &str,
    from_cursor: u64,
) -> Result<Option<TurnRecord>, LedgerError> {
    connection
        .query_row(
            &format!(
                "{} JOIN agent_chat_projection_turns b ON b.turn_id = t.turn_id WHERE b.conversation_id = ?1 AND b.first_projection_cursor < ?2 AND {} ORDER BY b.first_projection_cursor DESC LIMIT 1",
                super::conversations::turn_select("t"),
                visible_turn!("b.turn_id")
            ),
            params![conversation_id, from_cursor],
            super::conversations::decode_turn,
        )
        .optional()
        .map_err(storage_error)
}

#[cfg(test)]
#[path = "projection_window_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "projection_window_budget_tests.rs"]
mod budget_tests;

#[cfg(test)]
#[path = "projection_window_carry_cost_tests.rs"]
mod carry_cost_tests;
