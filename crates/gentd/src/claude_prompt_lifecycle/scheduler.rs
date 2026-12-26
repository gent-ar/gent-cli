use gent_drivers::interrupt::ProcessTreeSignal;
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::HostEpoch;

use super::{ClaudePromptDispatchOutcome, ClaudePromptLifecycle, ClaudePromptPoll};
use crate::ordinary_lifecycle_cadence::DISPATCH_BURST;
use crate::public_driver_runtime::run_failure::storage_full;
use std::time::Instant;

impl<L, D, R> ClaudePromptLifecycle<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + NormalizedSessionBatchLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AttachmentLedger
        + gent_ports::AgentChatReadLedger
        + AgentChatRunContextReader
        + ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: super::ClaudePromptExecution + Clone,
    R: PublicProviderResolver,
{
    #[must_use]
    pub(crate) fn active_len(&self) -> usize {
        self.active.len() + self.warm.len()
    }

    #[must_use]
    pub(crate) fn needs_poll(&self) -> bool {
        self.claimed_last
            || self.storage_blocked.is_some()
            || self.runtime.holds_launches()
            || self
                .active
                .values()
                .any(|binding| !binding.liveness().idle())
    }

    pub(crate) fn poll_active(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<ClaudePollBatch, RuntimeError> {
        self.recover_storage_blocked_prompt(host_epoch)?;
        let run_ids = self.active.keys().cloned().collect::<Vec<_>>();
        let mut batch = ClaudePollBatch::default();
        for run_id in &run_ids {
            match self.poll(run_id, host_epoch) {
                Ok(Some(ClaudePromptPoll { facts, exited })) => {
                    batch.facts = batch.facts.saturating_add(facts);
                    batch.exited_runs += u16::from(exited);
                }
                Ok(None) => {}
                Err(error) => {
                    if let Err(error) = self.fail_run(run_id, host_epoch, error) {
                        if storage_full(&error)
                            && let Some(binding) = self.active.get(run_id)
                        {
                            self.storage_blocked =
                                Some((run_id.clone(), binding.prompt.message.message_id.clone()));
                        }
                        return Err(error);
                    }
                    batch.exited_runs += 1;
                }
            }
        }
        self.poll_warm();
        batch.polled_runs = u16::try_from(run_ids.len()).expect("owned run count fits u16");
        Ok(batch)
    }

    pub(crate) fn signal_active(&mut self, signal: ProcessTreeSignal) -> Result<u16, RuntimeError> {
        let run_ids = self
            .active
            .keys()
            .chain(self.warm.keys())
            .cloned()
            .collect::<Vec<_>>();
        for binding in self.active.values_mut() {
            binding.turns.begin_release();
        }
        for run_id in &run_ids {
            self.runner.signal_claude_process(run_id, signal)?;
        }
        Ok(u16::try_from(run_ids.len()).expect("active run count fits u16"))
    }

    pub(crate) fn tick(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<ClaudeLifecycleTick, RuntimeError> {
        let batch = self.poll_active(host_epoch)?;
        self.steer_active(host_epoch)?;
        self.apply_selections(host_epoch)?;
        let began = Instant::now();
        let mut dispatch = self.dispatch_next(host_epoch)?;
        while matches!(dispatch, ClaudePromptDispatchOutcome::Started { .. })
            && began.elapsed() < DISPATCH_BURST
        {
            match self.dispatch_next(host_epoch)? {
                ClaudePromptDispatchOutcome::Empty => break,
                next => dispatch = next,
            }
        }
        let dispatch = Some(dispatch);
        Ok(ClaudeLifecycleTick { dispatch, batch })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClaudeLifecycleTick {
    pub dispatch: Option<ClaudePromptDispatchOutcome>,
    pub batch: ClaudePollBatch,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ClaudePollBatch {
    pub polled_runs: u16,
    pub facts: u16,
    pub exited_runs: u16,
}
