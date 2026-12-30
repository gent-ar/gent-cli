use gent_types::{AgentChatConversationId, AgentChatRequestId};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY: &str =
    "agent-chat-temporary-conversations-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatDiscard {
    pub request_id: AgentChatRequestId,
    pub conversation_id: AgentChatConversationId,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::AgentChatIntentFrame;

    #[test]
    fn a_temporary_create_and_a_discard_round_trip_and_a_normal_create_omits_the_flag() {
        let create = json!({
            "type": "createConversation",
            "body": {"requestId": "r", "receiptId": "receipt", "workspacePath": "/w", "temporary": true}
        });
        let frame: AgentChatIntentFrame = serde_json::from_value(create.clone()).unwrap();
        assert_eq!(serde_json::to_value(&frame).unwrap(), create);
        let durable: AgentChatIntentFrame = serde_json::from_value(json!({
            "type": "createConversation",
            "body": {"requestId": "r", "receiptId": "receipt", "workspacePath": "/w", "temporary": false}
        }))
        .unwrap();
        assert!(
            serde_json::to_value(&durable).unwrap()["body"]
                .get("temporary")
                .is_none()
        );
        for discard in [
            json!({"type": "discardConversation", "body": {"requestId": "r", "conversationId": "c"}}),
            json!({"type": "conversationDiscarded", "body": {"requestId": "r", "conversationId": "c"}}),
        ] {
            let frame: AgentChatIntentFrame = serde_json::from_value(discard.clone()).unwrap();
            assert_eq!(serde_json::to_value(&frame).unwrap(), discard);
        }
    }
}
