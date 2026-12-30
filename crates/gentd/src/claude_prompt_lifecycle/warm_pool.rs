use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::AgentChatPromptSaved;

use super::{ClaudePromptExecution, ClaudePromptLifecycle};
use crate::provider_warm_pool::{
    IdleCandidate, WarmRun, discarded, evictions, reaped, release_each,
};

impl<L, D, R> ClaudePromptLifecycle<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + NormalizedSessionBatchLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AgentChatReadLedger
        + AgentChatRunContextReader
        + ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: ClaudePromptExecution + Clone,
    R: PublicProviderResolver,
{
    pub(super) fn make_room_for(
        &mut self,
        prompt: &AgentChatPromptSaved,
    ) -> Result<(), RuntimeError> {
        let evicted = evictions(
            self.pool_runs(),
            &prompt.run_id.0,
            &prompt.message.conversation_id,
            self.warm_capacity,
        );
        release_each(evicted, |run_id| self.release_owned(run_id))
    }

    pub(super) fn pool_runs(&self) -> Vec<WarmRun<'_>> {
        self.active
            .iter()
            .map(|(run_id, binding)| WarmRun {
                run_id,
                conversation_id: &binding.prompt.message.conversation_id,
                idle: binding.liveness().idle(),
                last_dispatch: binding.last_dispatch,
            })
            .chain(self.warm.iter().map(|(run_id, warm)| WarmRun {
                run_id,
                conversation_id: &warm.conversation_id,
                idle: true,
                last_dispatch: warm.last_dispatch,
            }))
            .collect()
    }

    pub(super) fn release_owned(&mut self, run_id: &str) -> Result<(), RuntimeError> {
        self.active.remove(run_id);
        self.warm.remove(run_id);
        if self.runner.has_claude_session(run_id) {
            self.release_session(run_id)?;
        }
        Ok(())
    }

    pub(super) fn mark_dispatched(&mut self, run_id: &str) {
        self.dispatches = self.dispatches.saturating_add(1);
        if let Some(binding) = self.active.get_mut(run_id) {
            binding.last_dispatch = self.dispatches;
        }
    }

    pub(super) fn reap(&mut self, now: std::time::Instant) -> Result<(), RuntimeError> {
        let ledger = self.runtime.ledger();
        let discarded = discarded(self.pool_runs(), |conversation_id| {
            gent_ports::AgentChatReadLedger::agent_chat_conversation_discarded(
                &ledger,
                conversation_id,
            )
        })?;
        release_each(discarded, |run_id| self.release_owned(run_id))?;
        let mut idle = Vec::new();
        for (run_id, binding) in &mut self.active {
            let liveness = binding.liveness();
            idle.extend(IdleCandidate::served(
                run_id,
                &binding.prompt.message.conversation_id,
                &mut binding.idle_since,
                liveness,
                now,
            ));
        }
        idle.extend(self.warm.iter().map(|(run_id, warm)| {
            IdleCandidate::unprompted(run_id, &warm.conversation_id, warm.since)
        }));
        let reaped = reaped(now, &idle, |conversation_id, run_id| {
            self.is_current(conversation_id, run_id)
        });
        release_each(reaped, |run_id| self.release_owned(run_id))
    }
}
