use std::collections::BTreeMap;

use gent_ports::{AgentChatSteerTaken, LedgerError};
use gent_types::HostEpoch;
use rusqlite::{OptionalExtension, Transaction};

use super::super::super::liveness::TERMINAL;
use super::super::super::queries::storage_error;

pub(in crate::sqlite) fn end_with_their_turns(
    transaction: &Transaction<'_>,
    host_epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let written = transaction
        .prepare(
            "SELECT d.message_id, m.run_id, m.turn_id FROM agent_chat_prompt_dispatches d JOIN agent_chat_steer_targets s ON s.message_id = d.message_id JOIN conversation_messages m ON m.message_id = d.message_id JOIN turns t ON t.turn_id = m.turn_id WHERE d.state = 'launching' AND s.state = 'claimed' AND t.phase = 'active' ORDER BY d.created_rowid",
        )
        .map_err(storage_error)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(storage_error)?
        .collect::<Result<Vec<(String, String, String)>, _>>()
        .map_err(storage_error)?;
    let mut opened = BTreeMap::new();
    for (message_id, run_id, own_turn) in written {
        let turn = match cut_turn(transaction, &message_id)? {
            Some(turn) => Some(turn),
            None => opened.get(&run_id).cloned(),
        };
        let taken = end(transaction, &message_id, host_epoch, turn.as_deref())?;
        if turn.is_none() && taken {
            opened.insert(run_id, own_turn);
        }
    }
    Ok(())
}

pub(super) fn ended_with_its_turn(
    transaction: &Transaction<'_>,
    message_id: &str,
    host_epoch: HostEpoch,
) -> Result<bool, LedgerError> {
    let turn = cut_turn(transaction, message_id)?;
    if turn.is_some() {
        end(transaction, message_id, host_epoch, turn.as_deref())?;
        return Ok(true);
    }
    super::super::super::agent_chat_stop::withdraw_if_marked(transaction, message_id, host_epoch)?;
    Ok(super::helpers::dispatch_state(transaction, message_id)? != "launching")
}

fn end(
    transaction: &Transaction<'_>,
    message_id: &str,
    host_epoch: HostEpoch,
    turn: Option<&str>,
) -> Result<bool, LedgerError> {
    super::super::super::agent_chat_stop::withdraw_if_marked(transaction, message_id, host_epoch)?;
    if super::helpers::dispatch_state(transaction, message_id)? != "launching" {
        return Ok(false);
    }
    super::steer::take_up(transaction, message_id, host_epoch, turn)
        .map(|taken| taken == AgentChatSteerTaken::Delivered)
}

fn cut_turn(
    transaction: &Transaction<'_>,
    message_id: &str,
) -> Result<Option<String>, LedgerError> {
    transaction
        .query_row(
            &format!("SELECT t.turn_id FROM agent_chat_steer_targets s JOIN conversation_messages m ON m.message_id = s.message_id JOIN turns t ON t.turn_id = s.turn_id AND t.run_id = m.run_id WHERE s.message_id = ?1 AND t.phase NOT IN {TERMINAL}"),
            [message_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}
