use gent_drivers::claude_turn_options::ClaudeTurnOptions;
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatSelectionApplication, HostEpoch};

use super::{ClaudePromptExecution, ClaudePromptLifecycle, missing_binding};
use crate::provider_run_state::live_selection::{SelectionRequest, SettlementScope};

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
    pub(super) fn apply_selections(&mut self, host_epoch: HostEpoch) -> Result<(), RuntimeError> {
        let run_ids = self
            .active
            .keys()
            .filter(|run_id| self.runner.has_claude_session(run_id))
            .cloned()
            .collect::<Vec<_>>();
        for run_id in run_ids {
            let binding = self.active.get(&run_id).ok_or_else(missing_binding)?;
            let conversation_id = binding.prompt.message.conversation_id.clone();
            let stored = self.runtime.selection_for_run(&conversation_id, &run_id)?;
            if !binding.selection.changed(&stored) {
                continue;
            }
            if !binding.turns.turn_open() {
                self.active
                    .get_mut(&run_id)
                    .ok_or_else(missing_binding)?
                    .selection
                    .relaunch_with(stored);
                continue;
            }
            let options = ClaudeTurnOptions::from_selection_with_permissions(
                &stored,
                binding.permission.mode,
            )
            .map_err(|error| gent_ports::PublicProviderRunError::Failed(error.to_string()))?
            .with_thinking_enabled(
                self.runtime
                    .ledger()
                    .current_conversation_config(&conversation_id)?
                    .and_then(|config| config.thinking_enabled),
            );
            self.selection_requests = self.selection_requests.saturating_add(1);
            let request = SelectionRequest::new(
                format!("{run_id}:{}:{}", host_epoch.0, self.selection_requests),
                stored,
                binding.turn_id(),
            );
            let request = match self.runner.apply_claude_selection(
                &run_id,
                &format!("{}-{}", host_epoch.0, self.selection_requests),
                &options,
            ) {
                Ok(request_ids) if !request_ids.is_empty() => request.awaiting(request_ids),
                Ok(_) => request.failed("Claude accepts no live selection change"),
                Err(error) => request.failed(error.to_string()),
            };
            if request.has_error() {
                self.settle_selection(&run_id, host_epoch, request)?;
            } else {
                self.active
                    .get_mut(&run_id)
                    .ok_or_else(missing_binding)?
                    .selection
                    .await_request(request);
            }
        }
        Ok(())
    }

    pub(super) fn selection_settled(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        request_id: &str,
        error: Option<String>,
    ) -> Result<(), RuntimeError> {
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        match binding.selection.answered(request_id, error) {
            Some(request) => self.settle_selection(run_id, host_epoch, request),
            None => Ok(()),
        }
    }

    fn settle_selection(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        request: SelectionRequest,
    ) -> Result<(), RuntimeError> {
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        let outcome = if request.has_error() {
            AgentChatSelectionApplication::Failed
        } else {
            AgentChatSelectionApplication::Applied
        };
        let settlement = binding.selection.settle(
            &SettlementScope {
                conversation_id: &binding.prompt.message.conversation_id,
                run_id,
                host_epoch,
            },
            request,
            outcome,
        );
        Ok(self
            .runtime
            .ledger()
            .settle_agent_chat_selection(&settlement)?)
    }
}
