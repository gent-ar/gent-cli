use super::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ClaudePromptExecution,
    ClaudePromptLifecycle, ConversationActivityLedger, ConversationContentReader, HostEpoch,
    Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicDriverFact,
    PublicProviderResolver, RuntimeError, TranscriptLedger, missing_binding,
};
use crate::public_driver_runtime::{NormalizedSessionFact, session::record_session_facts};
use gent_drivers::public_protocol::PublicWireFact;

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
    pub(super) fn record_wire(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        fact: &PublicWireFact,
    ) -> Result<(), RuntimeError> {
        self.record_facts(run_id, host_epoch, vec![fact.clone()])
    }

    pub(super) fn record_facts(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        facts: Vec<PublicWireFact>,
    ) -> Result<(), RuntimeError> {
        let mut inputs = Vec::with_capacity(facts.len());
        for fact in facts {
            match fact {
                fact @ PublicWireFact::SessionStarted { .. } => {
                    let event_id = self.next_event_id(run_id, host_epoch, "session")?;
                    self.runtime.record(
                        run_id,
                        &self.coordinator_id,
                        host_epoch,
                        PublicDriverFact::PublicWire { event_id, fact },
                    )?;
                }
                PublicWireFact::RateLimit(limit) => {
                    self.runtime.ledger().record_provider_rate_limit(
                        gent_types::AgentChatProvider::Claude,
                        run_id,
                        &limit,
                    )?;
                }
                fact => {
                    let binding = self.active.get(run_id).ok_or_else(missing_binding)?;
                    let recorded = crate::public_driver_runtime::session::recorded_wire_fact(
                        &mut self.compaction_notices,
                        binding.turn_id(),
                        &fact,
                    );
                    if let Some(fact) = recorded {
                        inputs.push(self.session_fact(run_id, host_epoch, fact)?);
                    }
                }
            }
        }
        record_session_facts(&self.runtime.ledger(), &self.coordinator_id, inputs)
    }

    fn session_fact(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        fact: PublicWireFact,
    ) -> Result<NormalizedSessionFact, RuntimeError> {
        let lifecycle_event_id = self.next_event_id(run_id, host_epoch, "wire")?;
        let transcript_event_id = self.next_event_id(run_id, host_epoch, "transcript")?;
        let activity_event_id = self.next_event_id(run_id, host_epoch, "activity")?;
        let binding = self.active.get(run_id).ok_or_else(missing_binding)?;
        Ok(NormalizedSessionFact {
            run_id: run_id.into(),
            turn_id: binding.turn_id().into(),
            conversation_id: binding.prompt.message.conversation_id.clone(),
            host_epoch,
            lifecycle_event_id,
            transcript_event_id,
            activity_event_id,
            fact,
        })
    }
}
