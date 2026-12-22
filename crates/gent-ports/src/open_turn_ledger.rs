use gent_types::AgentChatConversationId;

use crate::LedgerError;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenTurnConversation {
    pub conversation_id: AgentChatConversationId,
    pub execution_path: String,
}

pub trait OpenTurnLedger: Send + Sync {
    fn open_turn_conversations_within(
        &self,
        directory: &str,
    ) -> Result<Vec<OpenTurnConversation>, LedgerError>;
}
