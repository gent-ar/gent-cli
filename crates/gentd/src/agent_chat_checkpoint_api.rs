use std::path::Path;

use gent_ports::AgentChatCheckpointLedger;
use gent_protocol::AgentChatCheckpointFrame;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointFileRestore, AgentChatCheckpointRestore, AgentChatConversationId,
    AgentChatRequestId, AgentChatRunId, HostEpoch, ReceiptId,
};
use sha2::{Digest, Sha256};

use crate::agent_chat_intent_error::AgentChatIntentError;

#[path = "agent_chat_checkpoints.rs"]
pub(crate) mod capture;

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
            AgentChatCheckpointFrame::Checkpoints { .. }
            | AgentChatCheckpointFrame::Restored { .. } => {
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
        let restored = self
            .ledger
            .restore_file_checkpoint(
                restore,
                &stable_identity("receipt", &restore.request_id.0),
                &AgentChatRunId(stable_identity("run", &restore.request_id.0)),
            )
            .map_err(RuntimeError::Ledger)?;
        let (file_restore, restored_files) = if restore.restore_files {
            self.restore_files(&restore.conversation_id.0, restored.commit.as_deref())?
        } else {
            (AgentChatCheckpointFileRestore::NotRequested, Vec::new())
        };
        Ok(AgentChatCheckpointFrame::Restored {
            request_id: restore.request_id.0.clone(),
            conversation_id: restored.conversation_id.0,
            checkpoint_id: restored.checkpoint_id,
            run_id: restored.run_id.0,
            visible_through_ordinal: restored.visible_through_ordinal,
            file_restore,
            restored_files,
        })
    }

    fn restore_files(
        &self,
        conversation_id: &str,
        commit: Option<&str>,
    ) -> Result<(AgentChatCheckpointFileRestore, Vec<String>), AgentChatIntentError> {
        let workspace = self
            .ledger
            .conversation_workspace_path(conversation_id)
            .map_err(RuntimeError::Ledger)?;
        let (Some(commit), Some(workspace)) = (commit, workspace) else {
            return Ok((AgentChatCheckpointFileRestore::Unavailable, Vec::new()));
        };
        match gent_git::checkpoints::restore(Path::new(&workspace), commit) {
            Ok(Some(paths)) => Ok((AgentChatCheckpointFileRestore::Restored, paths)),
            Ok(None) => Ok((AgentChatCheckpointFileRestore::Unavailable, Vec::new())),
            Err(failure) => {
                Err(format!("checkpoint files were not restored: {}", failure.message).into())
            }
        }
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
