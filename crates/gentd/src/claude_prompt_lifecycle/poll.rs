use gent_drivers::claude_runner::ClaudeRunnerEffect;
use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::PublicProviderRunError;
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{DurableTurnPhase, HostEpoch, NormalizedProviderEvent};

use super::{
    ClaudePromptExecution, ClaudePromptLifecycle, ClaudePromptPoll, missing_binding, terminal,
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
    pub(crate) fn poll(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<Option<ClaudePromptPoll>, RuntimeError> {
        let effects = self.runner.poll_claude_prompt(run_id).map_err(|_| {
            RuntimeError::ProviderRun(PublicProviderRunError::Failed(
                "provider poll unavailable".into(),
            ))
        })?;
        let promoted = self.promote_queued_permission(run_id, host_epoch)?;
        let Some(effects) = effects.or_else(|| promoted.map(|_| Vec::new())) else {
            return Ok(None);
        };
        self.active
            .get_mut(run_id)
            .ok_or_else(missing_binding)?
            .idle_since = None;
        let mut facts: u16 = promoted.map_or(0, |record| record.facts);
        let mut result = None;
        let mut heard = Vec::new();
        for effect in effects {
            if self.belongs_to_halted_turn(run_id, &effect) {
                continue;
            }
            if !matches!(
                effect,
                ClaudeRunnerEffect::Fact(_) | ClaudeRunnerEffect::TurnResult { .. }
            ) {
                self.record_heard(run_id, host_epoch, &mut heard)?;
            }
            match effect {
                ClaudeRunnerEffect::Fact(fact) => {
                    let phase = terminal::phase(&fact);
                    heard.push(fact);
                    if let Some(phase) = phase {
                        self.record_heard(run_id, host_epoch, &mut heard)?;
                        self.settle_result(run_id, host_epoch, phase, result.take())?;
                    }
                    facts = facts.saturating_add(1);
                }
                ClaudeRunnerEffect::PermissionCancelled { request_id } => {
                    self.permission_cancelled(run_id, &request_id)?;
                }
                ClaudeRunnerEffect::ContinuationStarted => {
                    self.begin_provider_turn(run_id, host_epoch)?;
                }
                ClaudeRunnerEffect::TurnResult {
                    message_ids,
                    continuation,
                } => {
                    result = Some(super::settlement::TurnResult {
                        message_ids,
                        continuation,
                    });
                }
                ClaudeRunnerEffect::PermissionRequest(request) => {
                    facts = facts.saturating_add(
                        self.admit_permission_request(run_id, host_epoch, request)?
                            .facts,
                    );
                }
                ClaudeRunnerEffect::ResumeUnavailable => {
                    let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
                    if binding.session_recovery == super::SessionRecovery::NotNeeded {
                        binding.session_recovery = super::SessionRecovery::Unavailable;
                    }
                }
                ClaudeRunnerEffect::MessageStarted { message_id } => {
                    self.message_started(run_id, host_epoch, &message_id)?;
                    facts = facts.saturating_add(1);
                }
                ClaudeRunnerEffect::MessageCancelled { message_id } => {
                    self.message_cancelled(run_id, host_epoch, &message_id)?;
                    facts = facts.saturating_add(1);
                }
                ClaudeRunnerEffect::SelectionSettled { request_id, error } => {
                    self.selection_settled(run_id, host_epoch, &request_id, error)?;
                }
                ClaudeRunnerEffect::SessionState { idle } => {
                    self.session_reported(run_id, host_epoch, idle)?;
                }
                ClaudeRunnerEffect::Exited { code } => {
                    if let Some(binding) = self.active.get(run_id)
                        && binding.turns.turn_open()
                        && !binding.turns.releasing()
                        && binding.failure_reported_turn.as_deref() != Some(binding.turn_id())
                        && binding.session_recovery != super::SessionRecovery::Unavailable
                    {
                        let error = crate::public_driver_runtime::run_failure::provider_exited(
                            "Claude", code,
                        );
                        self.runtime.fail_claimed_prompt(
                            &binding.prompt.message.message_id,
                            &self.coordinator_id,
                            host_epoch,
                            &error,
                        )?;
                        crate::public_driver_runtime::run_failure::tolerate_run_scoped(
                            self.record_wire(
                                run_id,
                                host_epoch,
                                &crate::public_driver_runtime::run_failure::failure_fact(&error),
                            ),
                        )?;
                    }
                    self.record_exit(run_id, host_epoch, code)?;
                    if self.recover_unavailable_session(run_id, host_epoch)? {
                        return Ok(Some(ClaudePromptPoll {
                            facts: facts.saturating_add(1),
                            exited: false,
                        }));
                    }
                    self.settle_if_open(run_id, host_epoch, DurableTurnPhase::Failed)?;
                    self.release_steers(run_id, host_epoch)?;
                    self.active.remove(run_id);
                    return Ok(Some(ClaudePromptPoll {
                        facts,
                        exited: true,
                    }));
                }
            }
        }
        self.record_heard(run_id, host_epoch, &mut heard)?;
        Ok(Some(ClaudePromptPoll {
            facts,
            exited: false,
        }))
    }

    fn record_heard(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        heard: &mut Vec<PublicWireFact>,
    ) -> Result<(), RuntimeError> {
        self.record_facts(run_id, host_epoch, heard.clone())?;
        for fact in heard.drain(..) {
            self.track_child(run_id, &fact)?;
            if let PublicWireFact::Event(NormalizedProviderEvent::ProviderFailure { .. }) = fact {
                let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
                binding.failure_reported_turn = Some(binding.turn_id().to_owned());
            }
        }
        Ok(())
    }
}
