use serde::{Deserialize, Serialize};

use crate::{
    AgentChatConversationId, AgentChatRequestId, AgentChatRunId, HostEpoch, Receipt, ReceiptId,
    WorkspaceFileChange,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatCheckpointBoundary {
    TurnStart,
    TurnEnd,
}

impl AgentChatCheckpointBoundary {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnStart => "turnStart",
            Self::TurnEnd => "turnEnd",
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
    pub turn_id: String,
    pub boundary: AgentChatCheckpointBoundary,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentChatCheckpointRestored {
    pub receipt: Receipt,
    pub conversation_id: AgentChatConversationId,
    pub checkpoint_id: String,
    pub run_id: AgentChatRunId,
    pub visible_through_ordinal: u64,
    pub commit: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatCheckpointFileRestore {
    NotRequested,
    Restored,
    Unavailable,
}
