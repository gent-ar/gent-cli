use gent_drivers::interrupt::ProcessTreeSignal;
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::HostEpoch;

use crate::codex_prompt_lifecycle::{CodexLifecycleTick, CodexPollBatch, CodexPromptLifecycle};
use crate::public_driver_runtime::PublicDriversRuntime;

#[derive(Debug)]
pub(crate) struct ApprovedCodexHost<L, D, R> {
    lifecycle: CodexPromptLifecycle<L, D, R>,
    host_epoch: HostEpoch,
}

impl<L, D, R> ApprovedCodexHost<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + NormalizedSessionBatchLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AgentChatReadLedger
        + gent_ports::AgentChatRunContextReader
        + gent_ports::ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: crate::codex_prompt_lifecycle::CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    #[must_use]
    pub(crate) fn new(
        runtime: PublicDriversRuntime<L, D, R>,
        coordinator_id: String,
        host_epoch: HostEpoch,
        max_active: usize,
    ) -> Self {
        Self {
            lifecycle: CodexPromptLifecycle::new(runtime, coordinator_id)
                .with_warm_capacity(max_active),
            host_epoch,
        }
    }

    pub(crate) fn with_summaries(
        mut self,
        summaries: crate::conversation_summary_log::BackgroundQueue<String>,
    ) -> Self {
        self.lifecycle = self.lifecycle.with_summaries(summaries);
        self
    }

    #[must_use]
    pub(crate) fn active_len(&self) -> usize {
        self.lifecycle.active_len()
    }

    #[must_use]
    pub(crate) fn needs_drive(&self) -> bool {
        self.lifecycle.needs_poll()
    }

    pub(crate) fn signal_active(&self, signal: ProcessTreeSignal) -> Result<u16, RuntimeError> {
        self.lifecycle.signal_active(signal)
    }

    pub(crate) fn interrupt(&self, run_id: &str) -> Result<(), RuntimeError> {
        self.lifecycle.interrupt(run_id)
    }

    pub(crate) fn tend_warm_pool(
        &mut self,
        request: &crate::provider_warm_pool::WarmPoolRequest,
    ) -> Result<Option<gent_protocol::ProviderWarmOutcome>, RuntimeError> {
        self.lifecycle.tend_warm_pool(request, self.host_epoch)
    }

    pub(crate) fn interrupt_turn(
        &mut self,
        run_id: &str,
        turn_id: &str,
    ) -> Result<(), RuntimeError> {
        self.lifecycle.interrupt_turn(run_id, turn_id)
    }

    pub(crate) fn respond_permission(
        &self,
        run_id: &str,
        request_id: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        answers: Option<serde_json::Value>,
    ) -> Result<(), RuntimeError> {
        self.lifecycle
            .respond_permission(run_id, request_id, decision, answers)
    }

    pub(crate) fn drain(&mut self) -> Result<CodexPollBatch, RuntimeError> {
        self.lifecycle.poll_active(self.host_epoch)
    }

    pub(crate) fn tick(&mut self) -> Result<CodexLifecycleTick, RuntimeError> {
        self.lifecycle.tick(self.host_epoch)
    }
}
