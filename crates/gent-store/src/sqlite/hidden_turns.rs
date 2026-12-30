use std::collections::HashSet;

use gent_ports::LedgerError;
use gent_types::AgentChatProjectionEvent;
use rusqlite::{Connection, Params, Statement, params};
use serde_json::Value;

use super::agent_chat_projection_ledger::event;
use super::queries::storage_error;

macro_rules! visible_turn {
    ($turn:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 FROM agent_chat_hidden_turns h WHERE h.turn_id = ",
            $turn,
            ")"
        )
    };
}
pub(super) use visible_turn;

const CONVERSATION_FACTS: [&str; 6] = [
    "goalUpdated",
    "conversationCreated",
    "createdByConversation",
    "linkedConversationState",
    "sideQuestionSettled",
    "checkpointRestored",
];
pub(super) const HIDDEN: &str = "SELECT COALESCE(json_group_array(turn_id), '[]') FROM (SELECT turn_id FROM agent_chat_hidden_turns WHERE conversation_id = ?1 ORDER BY turn_id)";
const VISIBLE_BELOW: &str = "
    WITH RECURSIVE seen(turn) AS (
        SELECT MIN(json_extract(payload, '$.turnId')) FROM agent_chat_projection_events WHERE conversation_id = ?1
        UNION ALL
        SELECT (SELECT MIN(json_extract(payload, '$.turnId')) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND json_extract(payload, '$.turnId') > seen.turn)
        FROM seen WHERE seen.turn IS NOT NULL
    )
    SELECT MAX(cursor) FROM (
        SELECT (SELECT MAX(cursor) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND json_extract(payload, '$.turnId') = seen.turn AND cursor < ?2) AS cursor
        FROM seen WHERE NOT EXISTS (SELECT 1 FROM agent_chat_hidden_turns h WHERE h.turn_id = seen.turn)
        UNION ALL
        SELECT (SELECT MAX(cursor) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = fact.value AND cursor < ?2)
        FROM json_each(?3) fact
    )";
const HIDE: &str = "
    INSERT OR IGNORE INTO agent_chat_hidden_turns (turn_id, conversation_id)
    SELECT value, ?1 FROM json_each((SELECT hidden_turns_json FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?2))
    UNION
    SELECT m.turn_id, ?1 FROM conversation_message_ordinals o
    JOIN conversation_messages m ON m.message_id = o.message_id
    WHERE o.conversation_id = ?1 AND o.ordinal > ?3
    UNION
    SELECT p.turn_id, ?1 FROM agent_chat_projection_turns p
    WHERE p.conversation_id = ?1
      AND NOT EXISTS (SELECT 1 FROM conversation_messages m WHERE m.turn_id = p.turn_id)
      AND p.first_projection_cursor > (
        SELECT MIN(first.first_projection_cursor) FROM conversation_message_ordinals o
        JOIN conversation_messages m ON m.message_id = o.message_id
        JOIN agent_chat_projection_turns first ON first.conversation_id = ?1 AND first.turn_id = m.turn_id
        WHERE o.conversation_id = ?1 AND o.ordinal > ?3)";

pub(super) struct HiddenTurns(HashSet<String>);

impl HiddenTurns {
    pub(super) fn load(
        connection: &Connection,
        conversation_id: &str,
    ) -> Result<Self, LedgerError> {
        serde_json::from_str(&current(connection, conversation_id)?)
            .map(Self)
            .map_err(storage_error)
    }

    pub(super) fn shows_turn(&self, turn_id: &str) -> bool {
        !self.0.contains(turn_id)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn shows(&self, event: &AgentChatProjectionEvent) -> bool {
        self.shows_scoped(&event.payload, &event.payload["activity"])
    }

    pub(super) fn shows_fact(&self, fact: &Value) -> bool {
        self.shows_scoped(fact, fact)
    }

    fn shows_scoped(&self, scope: &Value, fact: &Value) -> bool {
        self.is_empty()
            || scope["turnId"]
                .as_str()
                .is_none_or(|turn_id| self.shows_turn(turn_id))
            || fact["type"]
                .as_str()
                .is_some_and(|kind| CONVERSATION_FACTS.contains(&kind))
    }

    pub(super) fn visible(
        &self,
        statement: &mut Statement<'_>,
        params: impl Params,
        limit: usize,
    ) -> Result<Vec<AgentChatProjectionEvent>, LedgerError> {
        statement
            .query_map(params, event)
            .map_err(storage_error)?
            .filter(|row| row.as_ref().map_or(true, |event| self.shows(event)))
            .take(limit)
            .collect::<Result<_, _>>()
            .map_err(storage_error)
    }
}

pub(super) fn visible_below(
    connection: &Connection,
    conversation_id: &str,
    kind: &str,
    cursor: u64,
) -> Result<u64, LedgerError> {
    let facts: &[&str] = match kind {
        "activity" => &CONVERSATION_FACTS,
        _ => &[],
    };
    let facts = serde_json::to_string(facts).map_err(storage_error)?;
    connection
        .prepare_cached(VISIBLE_BELOW)
        .and_then(|mut statement| {
            statement.query_row(params![conversation_id, cursor, facts], |row| {
                row.get::<_, Option<u64>>(0)
            })
        })
        .map(|visible| visible.map_or(0, |visible| visible + 1))
        .map_err(storage_error)
}

pub(super) fn current(
    connection: &Connection,
    conversation_id: &str,
) -> Result<String, LedgerError> {
    connection
        .prepare_cached(HIDDEN)
        .and_then(|mut statement| statement.query_row([conversation_id], |row| row.get(0)))
        .map_err(storage_error)
}

pub(super) fn rewind(
    connection: &Connection,
    conversation_id: &str,
    checkpoint_id: &str,
    through_ordinal: u64,
) -> Result<Vec<String>, LedgerError> {
    connection
        .execute(
            "DELETE FROM agent_chat_hidden_turns WHERE conversation_id = ?1",
            [conversation_id],
        )
        .map_err(storage_error)?;
    connection
        .execute(
            HIDE,
            params![conversation_id, checkpoint_id, through_ordinal],
        )
        .map_err(storage_error)?;
    serde_json::from_str(&current(connection, conversation_id)?).map_err(storage_error)
}
