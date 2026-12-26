use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatPromptSaved, AgentChatProvider, DurableTurnPhase, HostEpoch, ToolPhase};

use super::{ClaudePromptDispatchOutcome, ClaudePromptExecution, ClaudePromptLifecycle};
use crate::public_driver_runtime::run_failure::{
    failure_fact, is_daemon_fatal, storage_full, tolerate_run_scoped,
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
    pub(super) fn recover_storage_blocked_prompt(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        let Some((run_id, message_id)) = self.storage_blocked.as_ref() else {
            return Ok(());
        };
        if self.runner.has_claude_session(run_id) {
            let _ = self.runner.release_claude_session(run_id);
        }
        self.runtime
            .end_background_commands(run_id, ToolPhase::Interrupted)?;
        if let Some(binding) = self.active.get(run_id) {
            for steer in &binding.steers {
                self.runtime.interrupt_storage_blocked_prompt(
                    &steer.message.message_id,
                    &self.coordinator_id,
                    host_epoch,
                )?;
            }
        }
        self.runtime.interrupt_storage_blocked_prompt(
            message_id,
            &self.coordinator_id,
            host_epoch,
        )?;
        self.active.remove(run_id);
        self.storage_blocked = None;
        Ok(())
    }

    pub(super) fn release_outdated_session(&mut self, run_id: &str) -> Result<(), RuntimeError> {
        let Some(binding) = self
            .active
            .get(run_id)
            .filter(|binding| binding.liveness().accepts_prompt())
        else {
            return Ok(());
        };
        let launched = binding.permission.clone();
        let conversation_id = binding.prompt.message.conversation_id.clone();
        let respawn = binding.selection.respawn()
            || (binding.liveness().idle()
                && self.runtime.subagent_model_outdated(
                    run_id,
                    AgentChatProvider::Claude,
                    binding.subagents.as_ref(),
                )?);
        if self.runner.has_claude_session(run_id)
            && (respawn
                || !self.runtime.runs().launched_executable_is_current(run_id)?
                || self.runtime.run_policy(&conversation_id, run_id)? != launched)
        {
            self.active.remove(run_id);
            self.release_session(run_id)?;
        }
        Ok(())
    }

    pub(super) fn release_session(&self, run_id: &str) -> Result<(), RuntimeError> {
        let released = self.runner.release_claude_session(run_id);
        self.runtime
            .end_background_commands(run_id, ToolPhase::Interrupted)?;
        released.map_err(RuntimeError::from)
    }

    pub(super) fn fail_run(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        error: RuntimeError,
    ) -> Result<(), RuntimeError> {
        if is_daemon_fatal(&error) || storage_full(&error) {
            return Err(error);
        }
        eprintln!("Claude run {run_id} failed and was stopped: {error}");
        if self.runner.has_claude_session(run_id) {
            let _ = self.runner.release_claude_session(run_id);
        }
        tolerate_run_scoped(
            self.runtime
                .end_background_commands(run_id, ToolPhase::Failed),
        )?;
        tolerate_run_scoped(self.end_steers(run_id, host_epoch))?;
        if self
            .active
            .get(run_id)
            .is_some_and(|binding| binding.turns.turn_open())
        {
            let message_id = self
                .active
                .get(run_id)
                .expect("checked active Claude binding")
                .prompt
                .message
                .message_id
                .clone();
            tolerate_run_scoped(self.runtime.fail_claimed_prompt(
                &message_id,
                &self.coordinator_id,
                host_epoch,
                &error,
            ))?;
            tolerate_run_scoped(self.record_wire(run_id, host_epoch, &failure_fact(&error)))?;
            tolerate_run_scoped(self.settle_if_open(run_id, host_epoch, DurableTurnPhase::Failed))?;
        }
        tolerate_run_scoped(self.release_steers(run_id, host_epoch))?;
        self.active.remove(run_id);
        Ok(())
    }

    pub(super) fn fail_dispatch(
        &self,
        prompt: &AgentChatPromptSaved,
        host_epoch: HostEpoch,
        error: RuntimeError,
    ) -> Result<ClaudePromptDispatchOutcome, RuntimeError> {
        if is_daemon_fatal(&error) || storage_full(&error) {
            return Err(error);
        }
        eprintln!(
            "Claude prompt {} failed before its turn started: {error}",
            prompt.message.message_id
        );
        self.runtime.fail_claimed_prompt(
            &prompt.message.message_id,
            &self.coordinator_id,
            host_epoch,
            &error,
        )?;
        Ok(ClaudePromptDispatchOutcome::Unprovable {
            run_id: prompt.run_id.0.clone(),
        })
    }
}
