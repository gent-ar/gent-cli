use gent_ports::LedgerError;
use gent_types::{AgentChatRunId, HostEpoch};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::super::super::liveness::{EPOCH, dispatch_state, turn_open};
use super::super::super::queries::storage_error;
use super::super::super::{SqliteLedger, agent_chat_archive, turn_terminal};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointTurn {
    pub host_epoch: HostEpoch,
    pub conversation_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub workspace_path: String,
}

const TURN: &str =
    "SELECT t.conversation_id, t.run_id, t.turn_id, COALESCE(x.execution_path, w.canonical_path)";
const WORKSPACE: &str = "JOIN agent_chat_conversations a ON a.conversation_id = t.conversation_id JOIN workspaces w ON w.workspace_id = a.workspace_id LEFT JOIN agent_chat_conversation_worktrees x ON x.conversation_id = t.conversation_id";

impl SqliteLedger {
    pub fn conversation_has_open_turn(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        super::super::super::liveness::conversation_has_open_turn(&*self.lock()?, conversation_id)
    }

    pub fn conversation_removed(&self, conversation_id: &str) -> Result<bool, LedgerError> {
        agent_chat_archive::is_removed(&*self.lock()?, conversation_id)
    }

    pub fn launching_turn_without_checkpoint(
        &self,
        message_id: &str,
    ) -> Result<Option<CheckpointTurn>, LedgerError> {
        self.checkpoint_turn(
            &format!("{TURN}, {EPOCH} FROM conversation_messages m JOIN turns t ON t.turn_id = m.turn_id {WORKSPACE} WHERE m.message_id = ?1 AND NOT EXISTS (SELECT 1 FROM agent_chat_file_checkpoints c WHERE c.conversation_id = t.conversation_id AND c.turn_id = t.turn_id AND c.boundary = 'turnStart')"),
            message_id,
        )
    }

    pub fn pending_launch_runs(&self) -> Result<Vec<(AgentChatRunId, String)>, LedgerError> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare_cached(&format!("SELECT DISTINCT t.run_id, COALESCE(x.execution_path, w.canonical_path) FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id JOIN turns t ON t.turn_id = m.turn_id {WORKSPACE} WHERE d.state IN ('pending', 'claimed') AND {} = 'pending'", dispatch_state("d")))
            .map_err(storage_error)?;
        statement
            .query_map([], |row| Ok((AgentChatRunId(row.get(0)?), row.get(1)?)))
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)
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
        self.lock()?
            .query_row(query, [key], |row| {
                Ok(CheckpointTurn {
                    conversation_id: row.get(0)?,
                    run_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    workspace_path: row.get(3)?,
                    host_epoch: HostEpoch(row.get(4)?),
                })
            })
            .optional()
            .map_err(storage_error)
    }

    pub fn checkpoint_commit(
        &self,
        checkpoint_id: &str,
    ) -> Result<Option<Option<String>>, LedgerError> {
        self.lock()?
            .query_row(
                "SELECT commit_oid FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1",
                [checkpoint_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn current_checkpoint_run(&self, conversation_id: &str) -> Result<String, LedgerError> {
        self.lock()?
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
        let connection = self.lock()?;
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
