use serde::{Deserialize, Serialize};

use super::ConversationActivityFact;
use crate::HostEpoch;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationActivityScope {
    pub conversation_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub host_epoch: HostEpoch,
    pub cursor: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationActivityPage {
    pub facts: Vec<ConversationActivityFact>,
    pub next_after_cursor: Option<u64>,
}

impl ConversationActivityFact {
    #[must_use]
    pub fn scope(&self) -> &ConversationActivityScope {
        match self {
            Self::TurnStarted { scope }
            | Self::ContextUsage { scope, .. }
            | Self::ContextCompacted { scope }
            | Self::TokenUsage { scope, .. }
            | Self::RootActivity { scope, .. }
            | Self::RootPhase { scope, .. }
            | Self::WorkPhase { scope, .. }
            | Self::ToolActivity { scope, .. }
            | Self::ToolOutput { scope, .. }
            | Self::SubagentStarted { scope, .. }
            | Self::DecisionPending { scope, .. }
            | Self::DecisionSettled { scope, .. }
            | Self::PromptQueued { scope, .. }
            | Self::PromptHeld { scope, .. }
            | Self::ModelDownloadProgress { scope, .. }
            | Self::PromptReleased { scope, .. }
            | Self::PromptCanceled { scope, .. }
            | Self::PromptCancelRequested { scope, .. }
            | Self::PromptSteerRequested { scope, .. }
            | Self::PromptSteerRejected { scope, .. }
            | Self::SelectionUpdated { scope, .. }
            | Self::PromptSteered { scope, .. }
            | Self::PromptWithdrawn { scope, .. }
            | Self::InterruptRequested { scope }
            | Self::ContextCleared { scope, .. }
            | Self::WorkspaceChanges { scope, .. }
            | Self::Recovered { scope }
            | Self::Terminal { scope, .. }
            | Self::GoalUpdated { scope, .. }
            | Self::PlanUpdated { scope, .. }
            | Self::ConversationCreated { scope, .. }
            | Self::CreatedByConversation { scope, .. }
            | Self::ConversationMessageSent { scope, .. }
            | Self::ConversationWaitSettled { scope, .. }
            | Self::LinkedConversationState { scope, .. }
            | Self::SideQuestionSettled { scope, .. }
            | Self::UserCommand { scope, .. }
            | Self::UserCommandOutput { scope, .. } => scope,
            Self::CheckpointRestored(restored) => &restored.scope,
        }
    }
}
