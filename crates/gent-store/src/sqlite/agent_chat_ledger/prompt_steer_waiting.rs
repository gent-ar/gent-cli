use gent_ports::LedgerError;
use rusqlite::Connection;

use super::super::super::agent_chat_runs::on_another_account;
use super::super::super::liveness::dispatch_state;
use super::super::super::queries::storage_error;

pub(super) fn waiting_in_order() -> String {
    let state = dispatch_state("d");
    let on_another_account = on_another_account("m.run_id", "?1");
    format!(
        "SELECT d.message_id, {state} = 'pending' FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id WHERE m.conversation_id = (SELECT conversation_id FROM runs WHERE run_id = ?1) AND d.state IN ('awaiting_readiness', 'provisioning', 'pending', 'claimed') AND {state} IN ('awaiting_readiness', 'provisioning', 'pending') AND NOT EXISTS (SELECT 1 FROM agent_chat_steer_targets s WHERE s.message_id = d.message_id AND s.state = 'rejected') AND NOT {on_another_account} ORDER BY d.created_rowid"
    )
}

pub(in crate::sqlite) fn joining_in_order(
    connection: &Connection,
    run_id: &str,
) -> Result<Vec<String>, LedgerError> {
    let mut statement = connection
        .prepare_cached(&waiting_in_order())
        .map_err(storage_error)?;
    let waiting = statement
        .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(storage_error)?
        .collect::<Result<Vec<(String, bool)>, _>>()
        .map_err(storage_error)?;
    Ok(waiting
        .into_iter()
        .take_while(|(_, admitted)| *admitted)
        .map(|(message_id, _)| message_id)
        .collect())
}
