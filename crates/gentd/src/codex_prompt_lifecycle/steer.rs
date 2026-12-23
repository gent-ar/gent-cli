use gent_drivers::codex_session::CodexSteerOutcome;
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatRunId, AgentChatSteerReturn, AgentChatSteerReturnReason, HostEpoch};
use std::time::{Duration, Instant};

use super::{CodexPromptLifecycle, launch::provider_input, missing_binding};
use crate::public_driver_runtime::run_failure::storage_full;

const STEER_RETRY_DELAY: Duration = Duration::from_secs(1);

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
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: super::CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    pub(super) fn steer_active(&mut self, host_epoch: HostEpoch) -> Result<(), RuntimeError> {
        let run_ids = self
            .active
            .iter()
            .filter(|(run_id, binding)| {
                binding.turns.prompt_open()
                    && !binding.turns.releasing()
                    && binding
                        .steer_retry_at
                        .is_none_or(|retry_at| retry_at <= Instant::now())
                    && self.runner.codex_turn_steerable(run_id)
            })
            .map(|(run_id, _)| run_id.clone())
            .collect::<Vec<_>>();
        let ledger = self.runtime.ledger();
        for run_id in run_ids {
            let turn_id = self
                .active
                .get(&run_id)
                .ok_or_else(missing_binding)?
                .prompt
                .message
                .turn_id
                .clone();
            while let Some(prompt) = self.runtime.claim_joining_prompt(
                &self.coordinator_id,
                host_epoch,
                &AgentChatRunId(run_id.clone()),
                &turn_id,
            )? {
                let message_id = prompt.message.message_id.clone();
                let delivered = (|| {
                    self.runtime.begin_prompt_launch(
                        &message_id,
                        &self.coordinator_id,
                        host_epoch,
                    )?;
                    let written = provider_input(&self.runtime, &prompt.message, &run_id).and_then(
                        |(text, attachments)| {
                            self.runner
                                .steer_codex_turn(&run_id, &message_id, &text, &attachments)
                                .map_err(RuntimeError::from)
                        },
                    );
                    let Err(error) = written else {
                        return Ok(true);
                    };
                    if storage_full(&error) {
                        return Err(error);
                    }
                    eprintln!("Codex steer for prompt {message_id} was not delivered: {error}");
                    ledger.reject_steered_agent_chat_prompt_delivery(
                        &message_id,
                        &self.coordinator_id,
                        host_epoch,
                    )?;
                    Ok(false)
                })();
                let binding = self.active.get_mut(&run_id).ok_or_else(missing_binding)?;
                match delivered {
                    Ok(true) => binding.steers.push(prompt),
                    Ok(false) => {}
                    Err(error) => {
                        if storage_full(&error) {
                            binding.steers.push(prompt);
                            self.storage_blocked =
                                Some((run_id, binding.prompt.message.message_id.clone()));
                        }
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn resolve_steer(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        outcome: CodexSteerOutcome,
    ) -> Result<(), RuntimeError> {
        let (message_id, returned) = match outcome {
            CodexSteerOutcome::Consumed { message_id } => (message_id, None),
            CodexSteerOutcome::Rejected { message_id, error } => (
                message_id,
                Some((AgentChatSteerReturnReason::ProviderRejected, Some(error))),
            ),
            CodexSteerOutcome::Unconfirmed { message_id } => (
                message_id,
                Some((AgentChatSteerReturnReason::ProviderUnconfirmed, None)),
            ),
        };
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        let Some(index) = binding
            .steers
            .iter()
            .position(|steer| steer.message.message_id == message_id)
        else {
            return Ok(());
        };
        let turn_id = binding.prompt.message.turn_id.clone();
        match returned {
            None => {
                let _ = self.runtime.ledger().deliver_steered_agent_chat_prompt(
                    &message_id,
                    &self.coordinator_id,
                    host_epoch,
                    &turn_id,
                )?;
            }
            Some((reason, provider_message)) => {
                if reason == AgentChatSteerReturnReason::ProviderRejected {
                    binding.steer_retry_at = Some(Instant::now() + STEER_RETRY_DELAY);
                }
                self.return_unconsumed_steer(
                    &message_id,
                    host_epoch,
                    &AgentChatSteerReturn {
                        turn_id,
                        reason,
                        provider_message,
                    },
                )?;
            }
        }
        self.active
            .get_mut(run_id)
            .ok_or_else(missing_binding)?
            .steers
            .remove(index);
        Ok(())
    }

    pub(super) fn end_steers(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        let written = self
            .active
            .get(run_id)
            .filter(|binding| binding.turns.turn_open())
            .map(|binding| binding.steers.clone())
            .unwrap_or_default();
        written.into_iter().try_for_each(|steer| {
            self.resolve_steer(
                run_id,
                host_epoch,
                CodexSteerOutcome::Consumed {
                    message_id: steer.message.message_id,
                },
            )
        })
    }

    pub(super) fn release_steers(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        let Some(binding) = self.active.get_mut(run_id) else {
            return Ok(());
        };
        binding.steer_retry_at = None;
        let returned = AgentChatSteerReturn {
            turn_id: binding.prompt.message.turn_id.clone(),
            reason: AgentChatSteerReturnReason::ProviderUnconfirmed,
            provider_message: None,
        };
        let ledger = self.runtime.ledger();
        let mut released = 0;
        let result = binding.steers.iter().try_for_each(|steer| {
            ledger.return_steered_agent_chat_prompt(
                &steer.message.message_id,
                &self.coordinator_id,
                host_epoch,
                &returned,
            )?;
            released += 1;
            Ok(())
        });
        binding.steers.drain(..released);
        result
    }

    fn return_unconsumed_steer(
        &self,
        message_id: &str,
        host_epoch: HostEpoch,
        returned: &AgentChatSteerReturn,
    ) -> Result<(), RuntimeError> {
        Ok(self.runtime.ledger().return_steered_agent_chat_prompt(
            message_id,
            &self.coordinator_id,
            host_epoch,
            returned,
        )?)
    }
}
