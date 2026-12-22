use gent_types::{
    AgentChatConversationId, AgentChatConversationState, AgentChatConversationStateChange,
    ProviderUsage, Receipt, ReceiptId,
};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_CONVERSATION_STATE_CAPABILITY: &str = "agent-chat-conversation-state-v1";
pub const PROVIDER_USAGE_CAPABILITY: &str = "provider-usage-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ConversationStateFrame {
    ChangeConversationState {
        request_id: String,
        receipt_id: ReceiptId,
        conversation_id: AgentChatConversationId,
        change: AgentChatConversationStateChange,
    },
    ConversationStateChanged {
        request_id: String,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        state: AgentChatConversationState,
    },
    VisitConversation {
        request_id: String,
        conversation_id: AgentChatConversationId,
        through_cursor: u64,
        opened: bool,
    },
    ConversationVisited {
        request_id: String,
        conversation_id: AgentChatConversationId,
        state: AgentChatConversationState,
    },
    ReadProviderUsage {
        request_id: String,
    },
    ProviderUsage {
        request_id: String,
        providers: Vec<ProviderUsage>,
    },
}

impl ConversationStateFrame {
    #[must_use]
    pub const fn required_capability(&self) -> Option<&'static str> {
        match self {
            Self::ChangeConversationState { .. } | Self::VisitConversation { .. } => {
                Some(AGENT_CHAT_CONVERSATION_STATE_CAPABILITY)
            }
            Self::ReadProviderUsage { .. } => Some(PROVIDER_USAGE_CAPABILITY),
            Self::ConversationStateChanged { .. }
            | Self::ConversationVisited { .. }
            | Self::ProviderUsage { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_snooze_is_an_action_tagged_change() {
        let frame = ConversationStateFrame::ChangeConversationState {
            request_id: "request".into(),
            receipt_id: ReceiptId("receipt".into()),
            conversation_id: AgentChatConversationId("conversation".into()),
            change: AgentChatConversationStateChange::Snooze { until_unix_ms: 5 },
        };
        let wire = json!({"type":"changeConversationState","body":{
            "requestId":"request","receiptId":"receipt","conversationId":"conversation",
            "change":{"action":"snooze","untilUnixMs":5}}});
        assert_eq!(serde_json::to_value(&frame).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<ConversationStateFrame>(wire).unwrap(),
            frame
        );
    }
}
