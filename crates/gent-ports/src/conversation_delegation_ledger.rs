use gent_types::conversation_delegation::{ConversationHistoryPage, SettledDelegation};
use gent_types::{AgentChatConversationId, AgentChatPromptSaved, HostEpoch};

use crate::LedgerError;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversationWake {
    pub parent_conversation_id: String,
    pub settled: Vec<SettledDelegation>,
}

pub trait ConversationDelegationLedger: Send + Sync {
    fn arm_conversation_wake(
        &self,
        child_conversation_id: &str,
        host_epoch: HostEpoch,
        since: u64,
    ) -> Result<(), LedgerError>;

    fn disarm_conversation_wakes(
        &self,
        parent_conversation_id: &str,
        child_conversation_ids: &[&str],
    ) -> Result<(), LedgerError>;

    fn conversations_settled(
        &self,
        conversation_ids: &[AgentChatConversationId],
    ) -> Result<bool, LedgerError>;

    fn message_joins_since(&self, conversation_id: &str, cursor: u64) -> Result<bool, LedgerError>;

    fn halt_idle_conversation(&self, conversation_id: &str) -> Result<Vec<String>, LedgerError>;

    fn take_halted_delegations(&self) -> Result<Vec<String>, LedgerError>;

    fn due_conversation_wakes(&self) -> Result<Vec<ConversationWake>, LedgerError>;

    fn submit_conversation_wake(
        &self,
        wake: &ConversationWake,
        host_epoch: HostEpoch,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError>;

    fn running_linked_conversations(&self, conversation_id: &str) -> Result<usize, LedgerError>;
}

pub trait ConversationHistoryLedger: Send + Sync {
    fn conversation_history_page(
        &self,
        conversation_id: &str,
        before_ordinal: Option<u64>,
        max_bytes: usize,
    ) -> Result<ConversationHistoryPage, LedgerError>;
}
