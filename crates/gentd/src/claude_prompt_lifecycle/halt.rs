use gent_drivers::claude_runner::ClaudeRunnerEffect;
use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{NormalizedLifecycleSignal, NormalizedProviderEvent, ToolPhase};

use super::{ClaudePromptExecution, ClaudePromptLifecycle, missing_binding, terminal};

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
    pub(super) fn halt_provider_turn(&mut self, run_id: &str) -> Result<(), RuntimeError> {
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        if !std::mem::replace(&mut binding.halting, true) {
            self.runner.interrupt_claude_turn(run_id)?;
        }
        Ok(())
    }

    pub(super) fn belongs_to_halted_turn(
        &mut self,
        run_id: &str,
        effect: &ClaudeRunnerEffect,
    ) -> bool {
        let Some(binding) = self
            .active
            .get_mut(run_id)
            .filter(|binding| binding.halting)
        else {
            return false;
        };
        match effect {
            ClaudeRunnerEffect::Fact(fact) => {
                binding.halting = terminal::phase(fact).is_none();
                !ends_background_work(fact)
            }
            ClaudeRunnerEffect::SessionState { idle } => {
                binding.halting = !idle;
                false
            }
            ClaudeRunnerEffect::ContinuationStarted
            | ClaudeRunnerEffect::TurnResult { .. }
            | ClaudeRunnerEffect::PermissionRequest(_) => true,
            _ => false,
        }
    }
}

fn ends_background_work(fact: &PublicWireFact) -> bool {
    match fact {
        PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity { activity }) => {
            activity.phase != ToolPhase::Started
        }
        PublicWireFact::Event(event) => {
            matches!(event, NormalizedProviderEvent::ChildTerminal { .. })
        }
        _ => false,
    }
}
