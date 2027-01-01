use super::super::SqliteLedger;
pub(crate) use super::super::epoch::require_open;
use super::prompt_dispatch_readiness;
use gent_ports::{AgentChatPromptDispatchLedger, LedgerError};
use gent_types::{
    AgentChatPromptSaved, AgentChatProvider, AgentChatRunId, Command, DurableTurnPhase, Event,
    GoalRecord, HostEpoch, ProviderPromptReadinessBinding, ProviderPromptReadinessFailureBinding,
    Receipt,
};

impl AgentChatPromptDispatchLedger for SqliteLedger {
    fn goal_beside_user_prompt(&self, message_id: &str) -> Result<Option<GoalRecord>, LedgerError> {
        super::super::goal_ledger::follow_up::beside_prompt(&*self.read()?, message_id)
    }

    fn read_awaiting_agent_chat_prompts(
        &self,
        run_id: Option<&str>,
        after_message_id: &str,
        limit: u16,
    ) -> Result<Vec<AgentChatPromptSaved>, LedgerError> {
        awaiting::read(self, run_id, after_message_id, limit)
    }
    fn claim_agent_chat_prompt_dispatch(
        &self,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        claim_excluding_runs(self, coordinator_id, host_epoch, provider, &[])
    }
    fn claim_agent_chat_prompt_dispatch_excluding_runs(
        &self,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        claim_excluding_runs(self, coordinator_id, host_epoch, provider, excluded_run_ids)
    }
    fn has_pending_agent_chat_prompt_dispatch(
        &self,
        provider: AgentChatProvider,
    ) -> Result<bool, LedgerError> {
        helpers::has_pending(self, provider)
    }
    fn release_agent_chat_prompt_after_readiness(
        &self,
        message_id: &str,
        expected_run_id: &AgentChatRunId,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        prompt_dispatch_readiness::release(self, message_id, expected_run_id, host_epoch)
    }
    fn hold_agent_chat_prompt_for_admission(
        &self,
        prompt_receipt_id: &gent_types::ReceiptId,
        host_epoch: HostEpoch,
        reason: gent_types::PromptHoldReason,
    ) -> Result<(), LedgerError> {
        super::prompt_admission_hold::hold(self, prompt_receipt_id, host_epoch, reason)
    }
    fn agent_chat_prompt_admission(
        &self,
        prompt_receipt_id: &gent_types::ReceiptId,
    ) -> Result<gent_ports::PromptAdmission, LedgerError> {
        super::prompt_admission_hold::admission(self, prompt_receipt_id)
    }
    fn agent_chat_prompt_turn_id(
        &self,
        prompt_receipt_id: &gent_types::ReceiptId,
    ) -> Result<String, LedgerError> {
        super::prompt_admission_hold::turn_id(self, prompt_receipt_id)
    }
    fn release_verified_agent_chat_prompt_after_readiness(
        &self,
        command: &Command,
        terminal: &Event,
        binding: &ProviderPromptReadinessBinding,
    ) -> Result<Receipt, LedgerError> {
        prompt_dispatch_readiness::release_verified(self, command, terminal, binding)
    }
    fn fail_verified_agent_chat_prompt_after_readiness(
        &self,
        command: &Command,
        terminal: &Event,
        binding: &ProviderPromptReadinessFailureBinding,
    ) -> Result<Receipt, LedgerError> {
        prompt_dispatch_readiness::fail_verified(self, command, terminal, binding)
    }
    fn begin_agent_chat_prompt_launch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::launch(self, message_id, coordinator_id, host_epoch)
    }
    fn confirm_agent_chat_prompt_started(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::transition(self, message_id, coordinator_id, host_epoch, Step::START)
    }
    fn release_agent_chat_prompt_claim(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::transition(
            self,
            message_id,
            coordinator_id,
            host_epoch,
            Step::RELEASE_CLAIM,
        )
    }
    fn fail_agent_chat_prompt_prelaunch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        error: &str,
        failure_code: Option<gent_types::AgentChatFailureCode>,
    ) -> Result<(), LedgerError> {
        helpers::fail_prelaunch(
            self,
            message_id,
            coordinator_id,
            host_epoch,
            error,
            failure_code,
        )
    }
    fn release_agent_chat_prompt_unstarted_launch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::transition(
            self,
            message_id,
            coordinator_id,
            host_epoch,
            Step::RELEASE_UNSTARTED,
        )
    }
    fn record_agent_chat_prompt_failure_notice(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        error: &str,
        failure_code: Option<gent_types::AgentChatFailureCode>,
    ) -> Result<(), LedgerError> {
        failure_notice::record(
            self,
            message_id,
            coordinator_id,
            host_epoch,
            error,
            failure_code,
        )
    }
    fn next_steered_agent_chat_prompt_for_turn(
        &self,
        run_id: &AgentChatRunId,
        turn_id: &str,
    ) -> Result<Option<String>, LedgerError> {
        steer::next_for_turn(self, run_id, turn_id)
    }
    fn claim_steered_agent_chat_prompt_for_turn(
        &self,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        run_id: &AgentChatRunId,
        turn_id: &str,
    ) -> Result<Option<AgentChatPromptSaved>, LedgerError> {
        steer::claim_for_turn(self, coordinator_id, host_epoch, run_id, turn_id)
    }
    fn canceled_steered_agent_chat_prompts(
        &self,
        run_id: &AgentChatRunId,
    ) -> Result<Vec<String>, LedgerError> {
        super::super::agent_chat_stop::canceled_written(&*self.read()?, &run_id.0)
    }
    fn settle_agent_chat_selection(
        &self,
        settlement: &gent_types::AgentChatSelectionSettlement,
    ) -> Result<(), LedgerError> {
        super::switch_in_place::settle(self, settlement)
    }
    fn return_steered_agent_chat_prompt(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        returned: &gent_types::AgentChatSteerReturn,
    ) -> Result<(), LedgerError> {
        steer::return_unconsumed(self, message_id, coordinator_id, host_epoch, returned)
    }
    fn deliver_steered_agent_chat_prompt(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        turn_id: &str,
    ) -> Result<gent_ports::AgentChatSteerTaken, LedgerError> {
        steer::deliver(self, message_id, coordinator_id, host_epoch, turn_id)
    }
    fn start_steered_agent_chat_prompt_turn(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<gent_ports::AgentChatSteerTaken, LedgerError> {
        steer::start_turn(self, message_id, coordinator_id, host_epoch)
    }
    fn reject_steered_agent_chat_prompt_delivery(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::transition(
            self,
            message_id,
            coordinator_id,
            host_epoch,
            Step::REJECT_UNSTARTED,
        )
    }
    fn mark_agent_chat_prompt_unprovable(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        terminal::abandon_unprovable(self, message_id, coordinator_id, host_epoch)
    }
    fn settle_agent_chat_prompt_dispatch(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        helpers::transition(self, message_id, coordinator_id, host_epoch, Step::SETTLE)
    }
    fn interrupt_agent_chat_prompt_for_storage(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), LedgerError> {
        terminal::interrupt_for_storage(self, message_id, coordinator_id, host_epoch)
    }

    fn settle_agent_chat_prompt_terminal(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        phase: DurableTurnPhase,
    ) -> Result<(), LedgerError> {
        terminal::settle(self, message_id, coordinator_id, host_epoch, phase)
    }
    fn interrupt_unstarted_agent_chat_prompt(
        &self,
        run_id: &str,
        turn_id: Option<&str>,
        host_epoch: HostEpoch,
    ) -> Result<bool, LedgerError> {
        terminal::interrupt_unstarted(self, run_id, turn_id, host_epoch)
    }
}

#[path = "prompt_dispatch_claim.rs"]
mod claim;
#[path = "prompt_dispatch_helpers.rs"]
mod helpers;
use claim::claim_excluding_runs;
use helpers::DispatchTransition as Step;
pub(crate) use helpers::saved as saved_prompt;
#[path = "prompt_dispatch_awaiting.rs"]
mod awaiting;
#[path = "prompt_dispatch_failure_notice.rs"]
mod failure_notice;
#[path = "prompt_steer.rs"]
mod steer;
#[path = "prompt_steer_cut.rs"]
pub(in crate::sqlite) mod steer_cut;
#[path = "prompt_steer_waiting.rs"]
pub(in crate::sqlite) mod steer_waiting;
#[path = "prompt_dispatch_terminal.rs"]
mod terminal;
