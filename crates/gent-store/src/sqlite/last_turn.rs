use gent_ports::LedgerError;
use gent_types::{AgentChatTurnEnd, DurableTurnPhase, TurnTerminalCause};
use rusqlite::{Connection, params};

use crate::sqlite::cached_statements::first_row;
use crate::sqlite::conversations;
use crate::sqlite::hidden_turns::visible_turn;
use crate::sqlite::liveness;
use crate::sqlite::turn_terminal;

const ANSWER: &str = "SELECT cursor, is_partial, text FROM agent_chat_transcript_events WHERE turn_id = ?1 AND kind = 'assistantMessage' ORDER BY cursor DESC LIMIT 1";
const PROMPTED_SINCE: &str = concat!(
    "SELECT 1 FROM agent_chat_transcript_events e JOIN turns t ON t.turn_id = e.turn_id WHERE e.conversation_id = ?1 AND e.cursor > ?2 AND e.kind = 'userMessage' AND t.phase <> 'cancelled' AND ",
    visible_turn!("e.turn_id"),
    " LIMIT 1"
);

fn last_turn(columns: &str) -> String {
    format!(
        "SELECT {columns} FROM runs r CROSS JOIN turns last ON last.turn_id = (SELECT t.turn_id FROM turns t WHERE t.run_id = r.run_id AND t.phase <> 'cancelled' AND {} AND NOT {} ORDER BY t.sequence DESC LIMIT 1) WHERE r.conversation_id = ?1 ORDER BY last.rowid DESC LIMIT 1",
        visible_turn!("t.turn_id"),
        liveness::JOINED_ANOTHER_TURN
    )
}

pub(in crate::sqlite) struct LastTurn {
    run_id: String,
    turn_id: String,
    phase: DurableTurnPhase,
}

impl LastTurn {
    pub(in crate::sqlite) fn end(&self) -> Option<AgentChatTurnEnd> {
        match self.phase {
            DurableTurnPhase::Completed => None,
            DurableTurnPhase::Failed => Some(AgentChatTurnEnd::Failed),
            _ => Some(AgentChatTurnEnd::Interrupted),
        }
    }
}

pub(in crate::sqlite) fn ended(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<LastTurn>, LedgerError> {
    if liveness::conversation_has_open_turn(connection, conversation_id)? {
        return Ok(None);
    }
    first_row(
        connection,
        &last_turn("last.run_id, last.turn_id, last.phase"),
        [conversation_id],
        |row| {
            Ok(LastTurn {
                run_id: row.get(0)?,
                turn_id: row.get(1)?,
                phase: conversations::decode_phase(&row.get::<_, String>(2)?)?,
            })
        },
    )
}

pub(in crate::sqlite) fn precedes(
    connection: &Connection,
    conversation_id: &str,
    turn_id: &str,
) -> Result<bool, LedgerError> {
    let later = first_row(
        connection,
        &last_turn("last.rowid > (SELECT rowid FROM turns WHERE turn_id = ?2)"),
        [conversation_id, turn_id],
        |row| row.get::<_, bool>(0),
    )?;
    Ok(later != Some(true))
}

pub(in crate::sqlite) fn cause(
    connection: &Connection,
    conversation_id: &str,
    last: &LastTurn,
) -> Result<Option<TurnTerminalCause>, LedgerError> {
    if last.phase == DurableTurnPhase::Completed {
        return Ok(None);
    }
    if !last.phase.is_terminal() {
        return Ok(Some(TurnTerminalCause::GentdRestarted));
    }
    turn_terminal::cause::recorded(connection, conversation_id, &last.run_id, &last.turn_id)
}

pub(in crate::sqlite) fn asks_user(
    connection: &Connection,
    conversation_id: &str,
    last: &LastTurn,
) -> Result<bool, LedgerError> {
    if last.phase != DurableTurnPhase::Completed {
        return Ok(false);
    }
    let answer = first_row(connection, ANSWER, [&last.turn_id], |row| {
        Ok((
            row.get::<_, u64>(0)?,
            row.get::<_, bool>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let Some((cursor, partial, text)) = answer else {
        return Ok(false);
    };
    let prompted = first_row(
        connection,
        PROMPTED_SINCE,
        params![conversation_id, cursor],
        |_| Ok(()),
    )?;
    if prompted.is_some() {
        return Ok(false);
    }
    let text = if partial {
        super::unfinished_text(connection, &last.turn_id, "assistantMessage")?
    } else {
        text
    };
    Ok(gent_core::asks_question(&text))
}

#[cfg(test)]
#[path = "last_turn_tests.rs"]
mod tests;
