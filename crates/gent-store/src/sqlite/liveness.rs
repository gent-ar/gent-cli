use gent_ports::LedgerError;
use rusqlite::{Connection, OptionalExtension};

use super::queries::storage_error;

pub(super) const EPOCH: &str = "(SELECT epoch FROM host_state WHERE singleton = 1)";
pub(super) const TERMINAL: &str = "('completed', 'interrupted', 'cancelled', 'failed')";
pub(super) const MAY_READ_PENDING: &str = "('pending', 'claimed')";

pub(super) fn floor(connection: &Connection) -> Result<u64, LedgerError> {
    connection
        .query_row(
            "SELECT epoch_floor FROM host_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(super) fn turn_open(turn: &str) -> String {
    format!(
        "({turn}.phase NOT IN {TERMINAL} AND ({turn}.host_epoch = {EPOCH} OR {}))",
        not_begun(turn)
    )
}

pub(super) fn turn_phase(turn: &str) -> String {
    format!(
        "CASE WHEN {turn}.phase IN {TERMINAL} OR {} THEN {turn}.phase ELSE 'interrupted' END",
        turn_open(turn)
    )
}

pub(super) const JOINED_ANOTHER_TURN: &str = "EXISTS(SELECT 1 FROM conversation_messages joined_m CROSS JOIN agent_chat_projection_events joined_e ON joined_e.source_event_id = 'activity:agent-chat-queue:' || joined_m.message_id || ':steered' WHERE joined_m.turn_id = t.turn_id)";

pub(super) fn latest_turn(columns: &str, conversation: &str) -> String {
    let phase = turn_phase("t");
    format!(
        "SELECT {columns} FROM runs r CROSS JOIN turns t ON t.run_id = r.run_id WHERE r.conversation_id = {conversation} AND NOT {JOINED_ANOTHER_TURN} ORDER BY {phase} NOT IN {TERMINAL} DESC, t.rowid DESC LIMIT 1"
    )
}

pub(super) fn latest_turn_phase(conversation: &str) -> String {
    latest_turn(&turn_phase("t"), conversation)
}

pub(super) fn has_open_turn(conversation: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM turns open_turn WHERE open_turn.conversation_id = {conversation} AND {})",
        turn_open("open_turn")
    )
}

pub(super) fn working(conversation: &str) -> String {
    format!(
        "({} OR {})",
        has_open_turn(conversation),
        awaits_wake(conversation)
    )
}

pub(super) fn awaits_wake(conversation: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM agent_chat_conversation_wakes below JOIN agent_chat_conversation_links below_l ON below_l.child_conversation_id = below.child_conversation_id WHERE below_l.parent_conversation_id = {conversation})"
    )
}

pub(super) fn conversation_has_open_turn(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            &format!("SELECT {}", has_open_turn("?1")),
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(storage_error)
}

pub(super) fn interrupted_by_restart(
    connection: &Connection,
    turn_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            &format!(
                "SELECT NOT {} FROM turns t WHERE t.turn_id = ?1 AND t.phase NOT IN {TERMINAL}",
                turn_open("t")
            ),
            [turn_id],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map(|stale| stale.unwrap_or(false))
        .map_err(storage_error)
}

pub(super) fn dispatch_state(dispatch: &str) -> String {
    format!(
        "CASE WHEN {dispatch}.state IN ('claimed', 'launching', 'started') AND {dispatch}.host_epoch < {EPOCH} THEN CASE {dispatch}.state WHEN 'claimed' THEN 'pending' ELSE 'unprovable' END ELSE {dispatch}.state END"
    )
}

pub(super) fn permission_live(permission: &str) -> String {
    format!("json_extract({permission}.binding_json, '$.hostEpoch') = {EPOCH}")
}

pub(super) fn not_begun(turn: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM conversation_messages unbegun_m JOIN agent_chat_prompt_dispatches unbegun_d ON unbegun_d.message_id = unbegun_m.message_id WHERE unbegun_m.turn_id = {turn}.turn_id AND {} IN ('awaiting_readiness', 'provisioning', 'pending'))",
        dispatch_state("unbegun_d")
    )
}

#[cfg(test)]
#[path = "liveness_tests.rs"]
mod tests;
