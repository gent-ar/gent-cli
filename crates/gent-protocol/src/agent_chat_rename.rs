use gent_types::{AgentChatConversationId, AgentChatRequestId, Receipt, ReceiptId};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_RENAME_CAPABILITY: &str = "agent-chat-rename-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatRename {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub conversation_id: AgentChatConversationId,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatRenamed {
    pub request_id: AgentChatRequestId,
    pub receipt: Receipt,
    pub conversation_id: AgentChatConversationId,
    pub title: Option<String>,
}

#[cfg(test)]
mod tests {
    use gent_types::{AgentChatRequestId, ReceiptId};
    use serde_json::json;

    use super::AgentChatRename;
    use crate::AgentChatIntentFrame;

    #[test]
    fn a_rename_without_a_title_returns_to_the_automatic_title() {
        let cleared: AgentChatIntentFrame = serde_json::from_value(json!({
            "type": "renameConversation",
            "body": {"requestId": "r", "receiptId": "receipt", "conversationId": "c", "title": null}
        }))
        .unwrap();
        let omitted: AgentChatIntentFrame = serde_json::from_value(json!({
            "type": "renameConversation",
            "body": {"requestId": "r", "receiptId": "receipt", "conversationId": "c"}
        }))
        .unwrap();
        assert_eq!(cleared, omitted);
        assert_eq!(
            cleared,
            AgentChatIntentFrame::RenameConversation(AgentChatRename {
                request_id: AgentChatRequestId("r".into()),
                receipt_id: ReceiptId("receipt".into()),
                conversation_id: gent_types::AgentChatConversationId("c".into()),
                title: None,
            })
        );
    }
}
