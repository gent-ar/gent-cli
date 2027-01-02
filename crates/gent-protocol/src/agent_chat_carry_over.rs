use gent_types::{AgentChatConversationId, AgentChatRequestId, AgentChatRunId, Receipt, ReceiptId};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_CARRY_OVER_CAPABILITY: &str = "agent-chat-carry-over-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatCarryOver {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub source_conversation_id: AgentChatConversationId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatCarriedOver {
    pub request_id: AgentChatRequestId,
    pub receipt: Receipt,
    pub source_conversation_id: AgentChatConversationId,
    pub conversation_id: AgentChatConversationId,
    pub run_id: AgentChatRunId,
}

impl AgentChatCarriedOver {
    #[must_use]
    pub fn answers(&self, request: &AgentChatCarryOver) -> bool {
        self.request_id == request.request_id
            && self.receipt.receipt_id == request.receipt_id
            && self.source_conversation_id == request.source_conversation_id
            && self.conversation_id != request.source_conversation_id
    }
}
