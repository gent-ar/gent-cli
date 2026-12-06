use serde::{Deserialize, Serialize};

use crate::{AgentChatProvider, AgentChatSelection, HostEpoch};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatSelectionApplication {
    Applying,
    Applied,
    NextTurn,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatSelectionPendingReason {
    Applying,
    ProviderAppliesNextTurn,
    ProviderChange,
    ContextClear,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatSelectionPending {
    pub reason: AgentChatSelectionPendingReason,
    pub running_selection: AgentChatSelection,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentChatSelectionSettlement {
    pub settlement_id: String,
    pub conversation_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub host_epoch: HostEpoch,
    pub attempted: AgentChatSelection,
    pub previous: AgentChatSelection,
    pub outcome: AgentChatSelectionApplication,
    pub provider_message: Option<String>,
}

impl AgentChatProvider {
    #[must_use]
    pub fn applies_selection_mid_turn(
        self,
        previous: &AgentChatSelection,
        next: &AgentChatSelection,
    ) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex => previous.mode == next.mode,
            Self::Claurst => false,
        }
    }
}
