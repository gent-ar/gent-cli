use gent_ports::AgentChatCheckpointLedger;
use gent_protocol::AgentChatCheckpointFrame;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointRestore, AgentChatConversationId, AgentChatRequestId, AgentChatRunId,
    HostEpoch, ReceiptId,
};
use sha2::{Digest, Sha256};

use crate::agent_chat_intent_error::AgentChatIntentError;

#[path = "agent_chat_checkpoints.rs"]
pub(crate) mod capture;
#[path = "file_edit_capture.rs"]
pub(crate) mod file_edit_capture;
#[path = "agent_chat_file_edits.rs"]
pub(crate) mod file_edits;
#[path = "agent_chat_checkpoint_restore.rs"]
mod restore;
#[path = "agent_chat_turn_diff.rs"]
pub(crate) mod turn_diff;
#[path = "workspace_files.rs"]
mod workspace_files;

#[derive(Clone, Debug)]
pub(crate) struct AgentChatCheckpoints {
    ledger: SqliteLedger,
    approved: bool,
}

impl AgentChatCheckpoints {
    pub(crate) const fn new(ledger: SqliteLedger, approved: bool) -> Self {
        Self { ledger, approved }
    }

    pub(crate) fn exchange(
        &self,
        host_epoch: HostEpoch,
        frame: AgentChatCheckpointFrame,
    ) -> Result<AgentChatCheckpointFrame, AgentChatIntentError> {
        match frame {
            AgentChatCheckpointFrame::ListCheckpoints {
                request_id,
                conversation_id,
            } => Ok(AgentChatCheckpointFrame::Checkpoints {
                request_id,
                checkpoints: self
                    .ledger
                    .list_file_checkpoints(&conversation_id)
                    .map_err(RuntimeError::Ledger)?,
            }),
            AgentChatCheckpointFrame::RestoreCheckpoint {
                request_id,
                receipt_id,
                conversation_id,
                checkpoint_id,
                restore_files,
                restore_files_confirmation,
            } => self.restore(&AgentChatCheckpointRestore {
                request_id: AgentChatRequestId(request_id),
                receipt_id: ReceiptId(receipt_id),
                host_epoch,
                conversation_id: AgentChatConversationId(conversation_id),
                checkpoint_id,
                restore_files,
                restore_files_confirmation,
            }),
            AgentChatCheckpointFrame::ReadTurnDiff {
                request_id,
                conversation_id,
                turn_id,
                from,
                path,
            } => {
                let (text, truncated) = turn_diff::read(
                    &self.ledger,
                    &conversation_id,
                    &turn_id,
                    from,
                    path.as_deref(),
                )?;
                Ok(AgentChatCheckpointFrame::TurnDiff {
                    request_id,
                    conversation_id,
                    turn_id,
                    text,
                    truncated,
                })
            }
            AgentChatCheckpointFrame::Checkpoints { .. }
            | AgentChatCheckpointFrame::TurnDiff { .. }
            | AgentChatCheckpointFrame::Restored { .. }
            | AgentChatCheckpointFrame::RestoreIncomplete { .. } => {
                Err("checkpoint response frames are server-only".into())
            }
        }
    }

    fn restore(
        &self,
        restore: &AgentChatCheckpointRestore,
    ) -> Result<AgentChatCheckpointFrame, AgentChatIntentError> {
        if !self.approved {
            return Err("agent-chat authority is disabled".into());
        }
        let restored = restore::restore(
            &self.ledger,
            restore,
            &stable_identity("receipt", &restore.request_id.0),
            &AgentChatRunId(stable_identity("run", &restore.request_id.0)),
        )?;
        let request_id = restore.request_id.0.clone();
        let conversation_id = restored.conversation_id.0;
        let checkpoint_id = restored.checkpoint_id;
        let files = restored.files;
        Ok(match restored.run_id {
            Some(run_id) => AgentChatCheckpointFrame::Restored {
                request_id,
                conversation_id,
                checkpoint_id,
                run_id: run_id.0,
                visible_through_ordinal: restored.visible_through_ordinal,
                file_restore: files.file_restore,
                restored_files: files.restored_files,
                recovery_checkpoint_id: files.recovery_checkpoint_id,
                commands_ran_since: files.commands_ran_since,
            },
            None => AgentChatCheckpointFrame::RestoreIncomplete {
                request_id,
                conversation_id,
                checkpoint_id,
                restored_files: files.restored_files,
                unrestored_files: files.unrestored_files,
                recovery_checkpoint_id: files.recovery_checkpoint_id,
                commands_ran_since: files.commands_ran_since,
            },
        })
    }
}

fn stable_identity(kind: &str, request_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-checkpoint-v1\0");
    digest.update(kind.as_bytes());
    digest.update([0]);
    digest.update(request_id.as_bytes());
    format!("{kind}-{:x}", digest.finalize())
}
