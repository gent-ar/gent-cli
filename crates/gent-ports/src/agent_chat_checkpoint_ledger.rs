use gent_types::{
    AgentChatCheckpointFiles, AgentChatCheckpointPreparation, AgentChatCheckpointRestore,
    AgentChatCheckpointRestored, AgentChatFileCheckpoint, AgentChatRunId,
    AgentChatTurnCheckpointCapture,
};

use crate::LedgerError;

pub trait AgentChatCheckpointLedger: Send + Sync {
    fn save_turn_checkpoint(
        &self,
        capture: &AgentChatTurnCheckpointCapture,
        max_retained: usize,
    ) -> Result<AgentChatFileCheckpoint, LedgerError>;

    fn list_file_checkpoints(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<AgentChatFileCheckpoint>, LedgerError>;

    fn prepare_checkpoint_restore(
        &self,
        restore: &AgentChatCheckpointRestore,
        idempotency_key: &str,
    ) -> Result<AgentChatCheckpointPreparation, LedgerError>;

    fn settle_checkpoint_restore(
        &self,
        restore: &AgentChatCheckpointRestore,
        idempotency_key: &str,
        run_id: &AgentChatRunId,
        files: &AgentChatCheckpointFiles,
    ) -> Result<AgentChatCheckpointRestored, LedgerError>;
}
