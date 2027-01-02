use gent_types::{
    AgentChatConversationId, AgentChatConversationState, AgentChatConversationStateChange,
    AgentChatPromptSaved, AgentChatProvider, DueUsageLimitResume, HostEpoch, ProviderRateLimit,
    ProviderUsage, Receipt, ReceiptId,
};

use crate::LedgerError;

pub trait ConversationStateLedger: Send + Sync {
    fn change_conversation_state(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        change: &AgentChatConversationStateChange,
        now_unix_ms: u64,
    ) -> Result<(Receipt, AgentChatConversationState), LedgerError>;

    fn visit_conversation(
        &self,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        through_cursor: u64,
        opened: bool,
    ) -> Result<AgentChatConversationState, LedgerError>;

    fn wake_expired_snoozes(&self, now_unix_ms: u64) -> Result<(), LedgerError>;

    fn next_conversation_deadline(&self) -> Result<Option<u64>, LedgerError>;
}

pub trait UsageLimitResumeLedger: Send + Sync {
    fn schedule_usage_limit_resumes(&self, now_unix_ms: u64) -> Result<(), LedgerError>;

    fn due_usage_limit_resumes(
        &self,
        now_unix_ms: u64,
    ) -> Result<Vec<DueUsageLimitResume>, LedgerError>;

    fn submit_usage_limit_resume(
        &self,
        due: &DueUsageLimitResume,
        host_epoch: HostEpoch,
        text: &str,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError>;

    fn cancel_usage_limit_resume(&self, due: &DueUsageLimitResume) -> Result<(), LedgerError>;
}

pub trait ProviderUsageLedger: Send + Sync {
    fn record_provider_rate_limit(
        &self,
        provider: AgentChatProvider,
        run_id: &str,
        limit: &ProviderRateLimit,
    ) -> Result<(), LedgerError>;

    fn replace_provider_usage(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
        limits: &[ProviderRateLimit],
    ) -> Result<(), LedgerError>;

    fn provider_usage(&self) -> Result<Vec<ProviderUsage>, LedgerError>;
}
