use gent_ports::LedgerError;
use gent_types::{AgentChatQueueDelivery, HostEpoch};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::super::super::agent_chat_send_now::running_turn;
use super::super::super::agent_chat_steer_target::queue_delivery;
use super::super::super::liveness::{EPOCH, turn_open};
use super::super::super::queries::storage_error;
use super::super::super::{SqliteLedger, agent_chat_archive, turn_terminal};
use super::super::prompt_dispatch::steer_waiting::joining_in_order;
use super::capture_key;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointTurn {
    pub host_epoch: HostEpoch,
    pub conversation_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub workspace_path: String,
    pub during_turn_id: Option<String>,
}

const TURN: &str =
    "SELECT t.conversation_id, t.run_id, t.turn_id, COALESCE(x.execution_path, w.canonical_path)";
const WORKSPACE: &str = "JOIN agent_chat_conversations a ON a.conversation_id = t.conversation_id JOIN workspaces w ON w.workspace_id = a.workspace_id LEFT JOIN agent_chat_conversation_worktrees x ON x.conversation_id = t.conversation_id";

impl SqliteLedger {
    pub fn conversation_has_open_turn(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        super::super::super::liveness::conversation_has_open_turn(&*self.read()?, conversation_id)
    }

    pub fn conversation_removed(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        agent_chat_archive::is_removed(&*self.read()?, conversation_id)
    }

    pub fn launching_turn_without_checkpoint(
        &self,
        message_id: &str,
    ) -> Result<Option<CheckpointTurn>, LedgerError> {
        let Some(mut turn) = self.checkpoint_turn(
            &format!("{TURN}, {EPOCH} FROM conversation_messages m JOIN turns t ON t.turn_id = m.turn_id {WORKSPACE} JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id WHERE m.message_id = ?1 AND d.state <> 'settled'"),
            message_id,
        )?
        else {
            return Ok(None);
        };
        let connection = self.read()?;
        turn.during_turn_id = running_turn(&connection, &turn.conversation_id)?
            .map(|(_, running)| running)
            .filter(|running| *running != turn.turn_id);
        let captured = connection
            .query_row(
                "SELECT checkpoint_id, idempotency_key FROM agent_chat_file_checkpoints WHERE conversation_id = ?1 AND turn_id = ?2 AND boundary = 'turnStart'",
                [&turn.conversation_id, &turn.turn_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let current = captured
            .is_some_and(|(id, key)| key == capture_key(&id, turn.during_turn_id.as_deref()));
        Ok((!current).then_some(turn))
    }

    pub fn forget_turn_start(&self, turn: &CheckpointTurn) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "DELETE FROM agent_chat_file_checkpoints WHERE conversation_id = ?1 AND turn_id = ?2 AND boundary = 'turnStart'",
                [&turn.conversation_id, &turn.turn_id],
            )
            .map(|_| ())
            .map_err(storage_error)
    }

    pub fn prompts_sharing_launch_snapshot(
        &self,
        message_id: &str,
        turn: &CheckpointTurn,
    ) -> Result<Vec<String>, LedgerError> {
        let connection = self.read()?;
        let mut prompts = vec![message_id.to_owned()];
        let (delivery, _) = queue_delivery(&connection, &turn.conversation_id)?;
        if delivery == AgentChatQueueDelivery::JoinTurn {
            let joining = joining_in_order(&connection, &turn.run_id)?;
            prompts.extend(joining.into_iter().filter(|joining| joining != message_id));
        }
        Ok(prompts)
    }

    pub fn ended_turn_without_checkpoint(
        &self,
        conversation_id: &str,
    ) -> Result<Option<CheckpointTurn>, LedgerError> {
        self.checkpoint_turn(
            &format!("{TURN}, {EPOCH} FROM agent_chat_file_checkpoints s JOIN turns t ON t.turn_id = s.turn_id {WORKSPACE} WHERE s.conversation_id = ?1 AND s.boundary = 'turnStart' AND NOT {} AND NOT EXISTS (SELECT 1 FROM agent_chat_file_checkpoints later WHERE later.conversation_id = s.conversation_id AND (later.created_at_unix_ms, later.rowid) > (s.created_at_unix_ms, s.rowid)) LIMIT 1", turn_open("t")),
            conversation_id,
        )
    }

    fn checkpoint_turn(
        &self,
        query: &str,
        key: &str,
    ) -> Result<Option<CheckpointTurn>, LedgerError> {
        self.read()?
            .query_row(query, [key], |row| {
                Ok(CheckpointTurn {
                    conversation_id: row.get(0)?,
                    run_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    workspace_path: row.get(3)?,
                    host_epoch: HostEpoch(row.get(4)?),
                    during_turn_id: None,
                })
            })
            .optional()
            .map_err(storage_error)
    }

    pub fn checkpoint_commit(
        &self,
        checkpoint_id: &str,
    ) -> Result<Option<Option<String>>, LedgerError> {
        self.read()?
            .query_row(
                "SELECT commit_oid FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1",
                [checkpoint_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn current_checkpoint_run(&self, conversation_id: &str) -> Result<String, LedgerError> {
        self.read()?
            .query_row(
                "SELECT r.run_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = ?1 ORDER BY r.rowid DESC LIMIT 1",
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub fn checkpoint_repository_paths(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<String>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare("SELECT execution_path FROM agent_chat_conversation_worktrees WHERE conversation_id = ?1 UNION ALL SELECT w.canonical_path FROM agent_chat_conversations a JOIN workspaces w ON w.workspace_id = a.workspace_id WHERE a.conversation_id = ?1")
            .map_err(storage_error)?;
        statement
            .query_map([conversation_id], |row| row.get(0))
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)
    }

    pub fn record_checkpoint_failure(
        &self,
        turn_id: &str,
        reason: &str,
    ) -> Result<(), LedgerError> {
        let event_id = format!("checkpoint-failure:{turn_id}");
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let recorded: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_transcript_events WHERE event_id = ?1)",
                params![event_id],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if !recorded {
            turn_terminal::append_failure_notice(
                &transaction,
                turn_id,
                &event_id,
                &format!(
                    "Gent could not save a file checkpoint for this turn, so its files cannot be restored: {reason}"
                ),
            )?;
        }
        transaction.commit().map_err(storage_error)
    }
}
