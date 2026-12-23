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

pub(super) fn conversation_has_open_turn(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM turns t WHERE t.conversation_id = ?1 AND {})",
                turn_open("t")
            ),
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
