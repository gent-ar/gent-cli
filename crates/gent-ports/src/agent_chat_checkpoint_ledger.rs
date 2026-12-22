use gent_types::{
    AgentChatCheckpointRestore, AgentChatCheckpointRestored, AgentChatCheckpointSaved,
    AgentChatFileCheckpoint, AgentChatRunId, AgentChatTurnCheckpointCapture,
};

use crate::LedgerError;

pub trait AgentChatCheckpointLedger: Send + Sync {
    fn save_turn_checkpoint(
        &self,
        capture: &AgentChatTurnCheckpointCapture,
        max_retained: usize,
    ) -> Result<AgentChatCheckpointSaved, LedgerError>;

    fn list_file_checkpoints(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<AgentChatFileCheckpoint>, LedgerError>;

    fn latest_checkpoint_commit(
        &self,
        conversation_id: &str,
    ) -> Result<Option<String>, LedgerError>;

    fn restore_file_checkpoint(
        &self,
        restore: &AgentChatCheckpointRestore,
        idempotency_key: &str,
        run_id: &AgentChatRunId,
    ) -> Result<AgentChatCheckpointRestored, LedgerError>;
}
