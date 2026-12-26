use gent_ports::{ConversationDelegationLedger, ConversationWake, LedgerError};
use gent_types::conversation_delegation::{SettledDelegation, delegation_wake_text};
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptOrigin, AgentChatPromptSaved, AgentChatRequestId, HostEpoch, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::SqliteLedger;
use super::agent_chat_ledger::save_prompt_in;
use super::liveness::{conversation_has_open_turn, latest_turn_phase, turn_open, working};
use super::queries::storage_error;

const HALTED: &str = "EXISTS(SELECT 1 FROM agent_chat_projection_events e INDEXED BY agent_chat_projection_events_by_activity_type WHERE e.conversation_id = l.parent_conversation_id AND e.cursor > w.armed_cursor AND e.kind = 'activity' AND json_extract(e.payload, '$.activity.type') IN ('interruptRequested', 'terminal') AND (json_extract(e.payload, '$.activity.type') = 'interruptRequested' OR json_extract(e.payload, '$.activity.phase') IN ('interrupted', 'failed', 'dead') AND COALESCE(json_extract(e.payload, '$.activity.cause'), '') NOT IN ('steered', 'gentdRestarted')))";
const HIDDEN_TURN: &str = "EXISTS(SELECT 1 FROM agent_chat_hidden_turns h WHERE h.turn_id = COALESCE((SELECT p.turn_id FROM agent_chat_projection_turns p WHERE p.conversation_id = l.parent_conversation_id AND p.turn_id = l.created_turn_id AND w.armed_cursor BETWEEN p.first_projection_cursor AND p.last_projection_cursor), (SELECT p.turn_id FROM agent_chat_projection_turns p WHERE p.conversation_id = l.parent_conversation_id AND p.first_projection_cursor <= w.armed_cursor ORDER BY p.first_projection_cursor DESC LIMIT 1), l.created_turn_id))";
const ARMED: &str = "agent_chat_conversation_wakes w JOIN agent_chat_conversation_links l ON l.child_conversation_id = w.child_conversation_id";

impl ConversationDelegationLedger for SqliteLedger {
    fn arm_conversation_wake(
        &self,
        child_conversation_id: &str,
        host_epoch: HostEpoch,
        since: u64,
    ) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "INSERT INTO agent_chat_conversation_wakes (child_conversation_id, host_epoch, armed_cursor) VALUES (?1, ?2, ?3) ON CONFLICT(child_conversation_id) DO UPDATE SET armed_cursor = min(armed_cursor, excluded.armed_cursor), host_epoch = excluded.host_epoch",
                params![child_conversation_id, host_epoch.0, since],
            )
            .map(|_| ())
            .map_err(storage_error)
    }

    fn disarm_conversation_wakes(
        &self,
        parent_conversation_id: &str,
        child_conversation_ids: &[&str],
    ) -> Result<(), LedgerError> {
        let connection = self.lock()?;
        for child in child_conversation_ids {
            connection
                .execute(
                    "DELETE FROM agent_chat_conversation_wakes WHERE child_conversation_id = ?1 AND EXISTS(SELECT 1 FROM agent_chat_conversation_links l WHERE l.child_conversation_id = ?1 AND l.parent_conversation_id = ?2)",
                    [child, parent_conversation_id],
                )
                .map_err(storage_error)?;
        }
        Ok(())
    }

    fn message_joins_since(&self, conversation_id: &str, cursor: u64) -> Result<bool, LedgerError> {
        self.read()?
            .prepare_cached(&message_joins())
            .and_then(|mut statement| {
                statement.query_row(params![conversation_id, cursor], |row| row.get(0))
            })
            .map_err(storage_error)
    }

    fn conversations_settled(
        &self,
        conversation_ids: &[AgentChatConversationId],
    ) -> Result<bool, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&format!("SELECT {}", working("?1")))
            .map_err(storage_error)?;
        for conversation_id in conversation_ids {
            if statement
                .query_row([&conversation_id.0], |row| row.get::<_, bool>(0))
                .map_err(storage_error)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn halt_idle_conversation(&self, conversation_id: &str) -> Result<Vec<String>, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = immediate(&mut connection)?;
        let delegated = armed_below(
            &transaction,
            "l.parent_conversation_id = ?1",
            [conversation_id],
        )?;
        forget(&transaction, &delegated)?;
        for halted in delegated
            .iter()
            .map(String::as_str)
            .chain([conversation_id])
        {
            super::usage_limit_resume::cancel(&transaction, halted)?;
        }
        transaction.commit().map_err(storage_error)?;
        Ok(delegated)
    }

    fn take_halted_delegations(&self) -> Result<Vec<String>, LedgerError> {
        if armed_below(&*self.read()?, HALTED, [])?.is_empty() {
            return Ok(Vec::new());
        }
        let mut connection = self.lock()?;
        let transaction = immediate(&mut connection)?;
        let halted = armed_below(&transaction, HALTED, [])?;
        forget(&transaction, &halted)?;
        transaction.commit().map_err(storage_error)?;
        Ok(halted)
    }

    fn due_conversation_wakes(&self) -> Result<Vec<ConversationWake>, LedgerError> {
        let connection = self.read()?;
        let armed: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_conversation_wakes)",
                [],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if !armed {
            return Ok(Vec::new());
        }
        let settled = settled("s");
        let mut statement = connection
            .prepare_cached(&format!(
                "SELECT l.parent_conversation_id, w.child_conversation_id, l.label, ({}) FROM {ARMED} WHERE NOT EXISTS(SELECT 1 FROM agent_chat_conversation_wakes s JOIN agent_chat_conversation_links sl ON sl.child_conversation_id = s.child_conversation_id WHERE sl.parent_conversation_id = l.parent_conversation_id AND sl.created_turn_id = l.created_turn_id AND NOT ({settled})) ORDER BY l.parent_conversation_id, l.created_at_unix_seconds, l.rowid",
                latest_turn_phase("w.child_conversation_id")
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    SettledDelegation {
                        conversation_id: row.get(1)?,
                        label: row.get(2)?,
                        phase: super::conversations::decode_phase(&row.get::<_, String>(3)?)?,
                    },
                ))
            })
            .map_err(storage_error)?;
        let mut wakes: Vec<ConversationWake> = Vec::new();
        for row in rows {
            let (parent_conversation_id, child) = row.map_err(storage_error)?;
            match wakes.last_mut() {
                Some(wake) if wake.parent_conversation_id == parent_conversation_id => {
                    wake.settled.push(child);
                }
                _ => wakes.push(ConversationWake {
                    parent_conversation_id,
                    settled: vec![child],
                }),
            }
        }
        Ok(wakes)
    }

    fn submit_conversation_wake(
        &self,
        wake: &ConversationWake,
        host_epoch: HostEpoch,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = immediate(&mut connection)?;
        let conversation_ids: Vec<String> = wake
            .settled
            .iter()
            .map(|child| child.conversation_id.clone())
            .collect();
        let mut armed_at = None;
        for child in &conversation_ids {
            armed_at = still_armed(&transaction, child)?;
            if armed_at.is_none() {
                return Ok(None);
            }
        }
        let (Some(armed_at), Some(child)) = (armed_at, conversation_ids.last()) else {
            return Ok(None);
        };
        forget(&transaction, &conversation_ids)?;
        let parent = &wake.parent_conversation_id;
        if super::agent_chat_archive::is_archived(&transaction, parent)?
            || super::conversation_state::is_archived(&transaction, parent)?
        {
            transaction.commit().map_err(storage_error)?;
            return Ok(None);
        }
        let request_id = format!("linked-wake:{child}:{armed_at}");
        let saved = save_prompt_in(
            &transaction,
            &AgentChatPromptCreate {
                request_id: AgentChatRequestId(request_id.clone()),
                receipt_id: ReceiptId(request_id),
                host_epoch,
                conversation_id: AgentChatConversationId(parent.clone()),
                disposition: if conversation_has_open_turn(&transaction, parent)? {
                    AgentChatPromptDisposition::Queue
                } else {
                    AgentChatPromptDisposition::Send
                },
                text: delegation_wake_text(&wake.settled),
                attachment_ids: Vec::new(),
                tool_source_ids: Vec::new(),
            },
            None,
            &AgentChatPromptOrigin::LinkedCompletion { conversation_ids },
            false,
        )?;
        transaction.commit().map_err(storage_error)?;
        Ok(Some(saved))
    }

    fn running_linked_conversations(&self, conversation_id: &str) -> Result<usize, LedgerError> {
        self.read()?
            .query_row(
                &format!("WITH RECURSIVE above(id) AS (SELECT ?1 UNION SELECT l.parent_conversation_id FROM agent_chat_conversation_links l JOIN above ON l.child_conversation_id = above.id), tree(id) AS (SELECT l.child_conversation_id FROM agent_chat_conversation_links l JOIN above ON l.parent_conversation_id = above.id UNION SELECT l.child_conversation_id FROM agent_chat_conversation_links l JOIN tree ON l.parent_conversation_id = tree.id) SELECT count(*) FROM tree WHERE EXISTS(SELECT 1 FROM turns t WHERE t.conversation_id = tree.id AND {})", turn_open("t")),
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }
}

pub(super) fn forget_hidden(
    connection: &Connection,
    parent_conversation_id: &str,
) -> Result<(), LedgerError> {
    connection
        .execute(
            &format!("DELETE FROM agent_chat_conversation_wakes WHERE child_conversation_id IN (SELECT w.child_conversation_id FROM {ARMED} WHERE l.parent_conversation_id = ?1 AND {HIDDEN_TURN})"),
            [parent_conversation_id],
        )
        .map(|_| ())
        .map_err(storage_error)
}

pub(super) fn message_joins() -> String {
    format!(
        "SELECT EXISTS(SELECT 1 FROM conversation_messages m JOIN agent_chat_steer_targets s ON s.message_id = m.message_id JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id WHERE m.conversation_id = ?1 AND s.state = 'claimed' AND d.state = 'launching' AND {} = 'launching') OR EXISTS(SELECT 1 FROM agent_chat_projection_events INDEXED BY agent_chat_projection_events_by_activity_type WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'promptSteered' AND cursor > ?2)",
        super::liveness::dispatch_state("d")
    )
}

fn settled(wake: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM runs any_run CROSS JOIN turns any_turn ON any_turn.run_id = any_run.run_id WHERE any_run.conversation_id = {wake}.child_conversation_id) AND NOT {}",
        working(&format!("{wake}.child_conversation_id"))
    )
}

fn armed_below(
    connection: &Connection,
    first: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<String>, LedgerError> {
    connection
        .prepare_cached(&format!("WITH RECURSIVE below(id) AS (SELECT w.child_conversation_id FROM {ARMED} WHERE {first} UNION SELECT w.child_conversation_id FROM {ARMED} JOIN below ON l.parent_conversation_id = below.id) SELECT id FROM below"))
        .map_err(storage_error)?
        .query_map(params, |row| row.get(0))
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn immediate(connection: &mut Connection) -> Result<Transaction<'_>, LedgerError> {
    connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)
}

fn forget(connection: &Connection, children: &[String]) -> Result<(), LedgerError> {
    for child in children {
        connection
            .execute(
                "DELETE FROM agent_chat_conversation_wakes WHERE child_conversation_id = ?1",
                [child],
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

fn still_armed(connection: &Connection, child: &str) -> Result<Option<u64>, LedgerError> {
    connection
        .query_row(
            &format!("SELECT w.armed_cursor FROM {ARMED} WHERE w.child_conversation_id = ?1 AND NOT {HALTED}"),
            [child],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}
