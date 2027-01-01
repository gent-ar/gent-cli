use gent_types::{
    AgentChatPromptSaved, AgentChatProvider, AgentChatRunId, Command, DurableTurnPhase, Event,
    GoalRecord, HostEpoch, PromptHoldReason, ProviderPromptReadinessBinding,
    ProviderPromptReadinessFailureBinding, Receipt, ReceiptId,
};

use super::{AgentChatSteerTaken, PromptAdmission};
use crate::LedgerError;

pub trait AgentChatPromptDispatchLedger: Send + Sync {
    fn goal_beside_user_prompt(&self, message_id: &str) -> Result<Option<GoalRecord>, LedgerError>;

    fn read_awaiting_agent_chat_prompts(
        &self,
        _: Option<&str>,
        _: &str,
        _: u16,
    ) -> Result<Vec<AgentChatPromptSaved>, LedgerError> {
        Err(LedgerError::Invariant(
            "durable held prompt inspection is unavailable".into(),
        ))
    }

    fn release_verified_agent_chat_prompt_after_readiness(
        &self,
        _: &Command,
        _: &Event,
        _: &ProviderPromptReadinessBinding,
    ) -> Result<Receipt, LedgerError> {
        Err(LedgerError::Invariant(
            "verified agent chat prompt readiness release is unavailable".into(),
        ))
    }

    fn hold_agent_chat_prompt_for_admission(
        &self,
        _: &ReceiptId,
        _: HostEpoch,
        _: PromptHoldReason,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat prompt admission hold is unavailable".into(),
        ))
    }

    fn agent_chat_prompt_admission(&self, _: &ReceiptId) -> Result<PromptAdmission, LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat prompt admission state is unavailable".into(),
        ))
    }

    fn agent_chat_prompt_turn_id(&self, _: &ReceiptId) -> Result<String, LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat prompt turn identity is unavailable".into(),
        ))
    }

    fn fail_verified_agent_chat_prompt_after_readiness(
        &self,
        _: &Command,
        _: &Event,
        _: &ProviderPromptReadinessFailureBinding,
    ) -> Result<Receipt, LedgerError> {
        Err(LedgerError::Invariant(
            "verified agent chat prompt readiness failure is unavailable".into(),
        ))
    }

    fn release_agent_chat_prompt_after_readiness(
        &self,
        _: &str,
        _: &AgentChatRunId,
        _: HostEpoch,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat prompt readiness release is unavailable".into(),
        ))
    }

    fn claim_agent_chat_prompt_dispatch(
        &self,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError>;

    fn claim_agent_chat_prompt_dispatch_excluding_runs(
        &self,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        if excluded_run_ids.is_empty() {
            return self.claim_agent_chat_prompt_dispatch(coordinator_id, host_epoch, provider);
        }
        Err(LedgerError::Invariant(
            "agent chat excluded-run prompt claim is unavailable".into(),
        ))
    }

    fn has_pending_agent_chat_prompt_dispatch(
        &self,
        _: AgentChatProvider,
    ) -> Result<bool, LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat pending-dispatch inspection is unavailable".into(),
        ))
    }

    fn begin_agent_chat_prompt_launch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn confirm_agent_chat_prompt_started(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn release_agent_chat_prompt_claim(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn fail_agent_chat_prompt_prelaunch(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
        _: &str,
        _: Option<gent_types::AgentChatFailureCode>,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat prelaunch failure settlement is unavailable".into(),
        ))
    }

    fn record_agent_chat_prompt_failure_notice(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
        _: &str,
        _: Option<gent_types::AgentChatFailureCode>,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "owned launch failure notices are unavailable".into(),
        ))
    }

    fn release_agent_chat_prompt_unstarted_launch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn reject_steered_agent_chat_prompt_delivery(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "in-turn delivery rejection is unavailable".into(),
        ))
    }

    fn next_steered_agent_chat_prompt_for_turn(
        &self,
        _: &AgentChatRunId,
        _: &str,
    ) -> Result<Option<String>, LedgerError> {
        Err(LedgerError::Invariant(
            "in-turn prompt lookup is unavailable".into(),
        ))
    }

    fn claim_steered_agent_chat_prompt_for_turn(
        &self,
        _: &str,
        _: HostEpoch,
        _: &AgentChatRunId,
        _: &str,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        Err(LedgerError::Invariant(
            "in-turn prompt claim is unavailable".into(),
        ))
    }

    fn canceled_steered_agent_chat_prompts(
        &self,
        _: &AgentChatRunId,
    ) -> Result<Vec<String>, LedgerError> {
        Err(LedgerError::Invariant(
            "in-turn prompt cancellation is unavailable".into(),
        ))
    }

    fn settle_agent_chat_selection(
        &self,
        _: &gent_types::AgentChatSelectionSettlement,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat selection settlement is unavailable".into(),
        ))
    }

    fn return_steered_agent_chat_prompt(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
        _: &gent_types::AgentChatSteerReturn,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat steered prompt return is unavailable".into(),
        ))
    }

    fn deliver_steered_agent_chat_prompt(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
        _: &str,
    ) -> Result<AgentChatSteerTaken, LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat steered prompt delivery is unavailable".into(),
        ))
    }

    fn start_steered_agent_chat_prompt_turn(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
    ) -> Result<AgentChatSteerTaken, LedgerError> {
        Err(LedgerError::Invariant(
            "agent chat steered prompt turn start is unavailable".into(),
        ))
    }

    fn mark_agent_chat_prompt_unprovable(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn settle_agent_chat_prompt_dispatch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError>;

    fn interrupt_agent_chat_prompt_for_storage(
        &self,
        _message_id: &str,
        _coordinator_id: &str,
        _host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "ledger does not support prompt storage recovery".into(),
        ))
    }

    fn settle_agent_chat_prompt_terminal(
        &self,
        _: &str,
        _: &str,
        _: HostEpoch,
        _: DurableTurnPhase,
    ) -> Result<(), LedgerError> {
        Err(LedgerError::Invariant(
            "atomic agent chat terminal settlement is unavailable".into(),
        ))
    }

    fn interrupt_unstarted_agent_chat_prompt(
        &self,
        _: &str,
        _: Option<&str>,
        _: HostEpoch,
    ) -> Result<bool, LedgerError> {
        Err(LedgerError::Invariant(
            "unstarted agent chat prompt interruption is unavailable".into(),
        ))
    }
}
