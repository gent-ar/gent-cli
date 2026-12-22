use gent_types::conversation_delegation::{ConversationHistoryPage, LinkedConversationIsolation};
use gent_types::{AgentChatConversationId, AgentChatProvider, AgentChatRequestId, ReceiptId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedConversationCreate {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub parent_conversation_id: AgentChatConversationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentChatProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_parent: bool,
    #[serde(
        default,
        skip_serializing_if = "LinkedConversationIsolation::is_shared"
    )]
    pub isolation: LinkedConversationIsolation,
}

impl LinkedConversationCreate {
    #[must_use]
    pub fn new(
        request_id: AgentChatRequestId,
        receipt_id: ReceiptId,
        parent_conversation_id: AgentChatConversationId,
        label: String,
    ) -> Self {
        Self {
            request_id,
            receipt_id,
            parent_conversation_id,
            workspace_path: None,
            provider: None,
            model: None,
            account_id: None,
            label,
            prompt: None,
            origin_tool_use_id: None,
            wait_seconds: None,
            wake_parent: false,
            isolation: LinkedConversationIsolation::Shared,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHistoryRead {
    pub request_id: AgentChatRequestId,
    pub from_conversation_id: AgentChatConversationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_conversation_id: Option<AgentChatConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_ordinal: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHistoryReply {
    pub request_id: AgentChatRequestId,
    pub page: ConversationHistoryPage,
}
