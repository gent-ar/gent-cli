use gent_drivers::interrupt::ProcessTreeSignal;
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::HostEpoch;

use super::{CodexPromptDispatchOutcome, CodexPromptLifecycle};
use crate::ordinary_lifecycle_cadence::DISPATCH_BURST;
use crate::public_driver_runtime::run_failure::storage_full;
use std::time::Instant;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CodexLifecycleTick {
    pub dispatch: Option<CodexPromptDispatchOutcome>,
    pub polled_runs: u16,
    pub facts: u16,
    pub exited_runs: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CodexPollBatch {
    pub polled_runs: u16,
    pub facts: u16,
    pub exited_runs: u16,
}

impl<L, D, R> CodexPromptLifecycle<L, D, R>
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
        + gent_ports::AgentChatRunContextReader
        + gent_ports::ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: super::CodexPromptExecution + Clone,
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
            || self.warm.values().any(|warm| !warm.ready)
    }

    pub(crate) fn poll_active(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<CodexPollBatch, RuntimeError> {
        self.recover_storage_blocked_prompt(host_epoch)?;
        let run_ids = self.active.keys().cloned().collect::<Vec<_>>();
        let mut facts: u16 = 0;
        let mut exited_runs: u16 = 0;
        for run_id in &run_ids {
            match self.poll(run_id, host_epoch) {
                Ok(Some(result)) => {
                    facts = facts.saturating_add(result.facts);
                    exited_runs += u16::from(result.exited);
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
                    exited_runs += 1;
                }
            }
        }
        self.poll_warm();
        Ok(CodexPollBatch {
            polled_runs: u16::try_from(run_ids.len()).expect("owned run count fits u16"),
            facts,
            exited_runs,
        })
    }

    pub(crate) fn signal_active(&self, signal: ProcessTreeSignal) -> Result<u16, RuntimeError> {
        let run_ids = self
            .active
            .keys()
            .chain(self.warm.keys())
            .cloned()
            .collect::<Vec<_>>();
        for run_id in &run_ids {
            self.runner.signal_codex_process(run_id, signal)?;
        }
        Ok(u16::try_from(run_ids.len()).expect("active run count fits u16"))
    }

    pub(crate) fn tick(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<CodexLifecycleTick, RuntimeError> {
        let batch = self.poll_active(host_epoch)?;
        self.send_unsent_interrupts();
        self.steer_active(host_epoch)?;
        self.apply_selections(host_epoch)?;
        let began = Instant::now();
        let mut dispatch = self.dispatch_next(host_epoch)?;
        while matches!(dispatch, CodexPromptDispatchOutcome::Started { .. })
            && began.elapsed() < DISPATCH_BURST
        {
            match self.dispatch_next(host_epoch)? {
                CodexPromptDispatchOutcome::Empty => break,
                next => dispatch = next,
            }
        }
        let dispatch = Some(dispatch);
        Ok(CodexLifecycleTick {
            dispatch,
            polled_runs: batch.polled_runs,
            facts: batch.facts,
            exited_runs: batch.exited_runs,
        })
    }
}
