use serde::{Deserialize, Serialize};

use crate::{
    AgentChatConversationId, AgentChatRequestId, AgentChatRunId, HostEpoch, ReceiptId,
    WorkspaceFileChange,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatCheckpointBoundary {
    TurnStart,
    TurnEnd,
    BeforeRestore,
}

impl AgentChatCheckpointBoundary {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnStart => "turnStart",
            Self::TurnEnd => "turnEnd",
            Self::BeforeRestore => "beforeRestore",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChatFileCheckpoint {
    pub checkpoint_id: String,
    pub conversation_id: AgentChatConversationId,
    pub run_id: AgentChatRunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub boundary: AgentChatCheckpointBoundary,
    pub message_ordinal: u64,
    pub created_at_unix_ms: u64,
    pub files_available: bool,
    pub changed_files: Vec<WorkspaceFileChange>,
    pub changed_files_truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentChatTurnCheckpointCapture {
    pub checkpoint_id: String,
    pub host_epoch: HostEpoch,
    pub conversation_id: AgentChatConversationId,
    pub run_id: AgentChatRunId,
    pub turn_id: Option<String>,
    pub boundary: AgentChatCheckpointBoundary,
    pub during_turn_id: Option<String>,
    pub restoring_checkpoint_id: Option<String>,
    pub commit: Option<String>,
    pub changed_files: Vec<WorkspaceFileChange>,
    pub changed_files_truncated: bool,
    pub created_at_unix_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentChatCheckpointSaved {
    pub checkpoint: AgentChatFileCheckpoint,
    pub created: bool,
    pub evicted_checkpoint_ids: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentChatCheckpointRestore {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub host_epoch: HostEpoch,
    pub conversation_id: AgentChatConversationId,
    pub checkpoint_id: String,
    pub restore_files: bool,
    pub restore_files_confirmation: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChatCheckpointFiles {
    pub file_restore: AgentChatCheckpointFileRestore,
    pub restored_files: Vec<String>,
    pub unrestored_files: Vec<String>,
    pub recovery_checkpoint_id: Option<String>,
}

impl AgentChatCheckpointFiles {
    #[must_use]
    pub const fn untouched(file_restore: AgentChatCheckpointFileRestore) -> Self {
        Self {
            file_restore,
            restored_files: Vec::new(),
            unrestored_files: Vec::new(),
            recovery_checkpoint_id: None,
        }
    }

    #[must_use]
    pub fn requested(&self) -> bool {
        self.file_restore != AgentChatCheckpointFileRestore::NotRequested
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChatCheckpointRestored {
    pub conversation_id: AgentChatConversationId,
    pub checkpoint_id: String,
    pub run_id: Option<AgentChatRunId>,
    pub visible_through_ordinal: u64,
    pub files: AgentChatCheckpointFiles,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentChatCheckpointPreparation {
    Replayed(Box<AgentChatCheckpointRestored>),
    Ready { commit: Option<String> },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatCheckpointFileRestore {
    NotRequested,
    Restored,
    Unavailable,
}
