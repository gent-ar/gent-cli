use gent_drivers::codex_session::{CodexSettingsOutcome, CodexTurnOptions};
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatSelectionApplication, HostEpoch};

use super::{CodexPromptExecution, CodexPromptLifecycle, missing_binding};
use crate::provider_run_state::live_selection::{SelectionRequest, SettlementScope};

const SETTINGS_REQUEST: &str = "turn/settings/update";

impl<L, D, R> CodexPromptLifecycle<L, D, R>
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
    D: CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    pub(crate) fn apply_selections(&mut self, host_epoch: HostEpoch) -> Result<(), RuntimeError> {
        let run_ids = self
            .active
            .keys()
            .filter(|run_id| self.runner.has_codex_session(run_id))
            .cloned()
            .collect::<Vec<_>>();
        for run_id in run_ids {
            let binding = self.active.get(&run_id).ok_or_else(missing_binding)?;
            let conversation_id = binding.prompt.message.conversation_id.clone();
            let stored = self.runtime.selection_for_run(&conversation_id, &run_id)?;
            if !binding.selection.changed(&stored) {
                continue;
            }
            let turn_open = binding.turns.turn_open();
            if stored.mode != binding.selection.applied().mode {
                self.binding(&run_id)?.selection.relaunch_with(stored);
                continue;
            }
            let updated = CodexTurnOptions::from_selection_with_permissions(
                &stored,
                None,
                binding.permission.mode,
            )
            .map_err(|error| error.to_string())
            .and_then(|options| {
                self.runner
                    .update_codex_settings(&run_id, &options)
                    .map_err(|error| error.to_string())
            });
            self.selection_requests = self.selection_requests.saturating_add(1);
            let request = SelectionRequest::new(
                format!("{run_id}:{}:{}", host_epoch.0, self.selection_requests),
                stored.clone(),
                binding.turn_id(),
            );
            match updated {
                Ok(true) => self
                    .binding(&run_id)?
                    .selection
                    .await_request(request.awaiting([SETTINGS_REQUEST.to_owned()])),
                Ok(false) if !turn_open => self.binding(&run_id)?.selection.adopt(stored),
                Ok(false) => {}
                Err(error) => {
                    if turn_open {
                        self.settle_selection(
                            &run_id,
                            host_epoch,
                            request.failed(error),
                            AgentChatSelectionApplication::NextTurn,
                        )?;
                    }
                    self.binding(&run_id)?.selection.relaunch_with(stored);
                }
            }
        }
        Ok(())
    }

    pub(super) fn settings_settled(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        outcome: CodexSettingsOutcome,
    ) -> Result<(), RuntimeError> {
        let Some(request) = self
            .binding(run_id)?
            .selection
            .answered(SETTINGS_REQUEST, None)
        else {
            return Ok(());
        };
        match outcome {
            CodexSettingsOutcome::Applied => self.settle_selection(
                run_id,
                host_epoch,
                request,
                AgentChatSelectionApplication::Applied,
            ),
            CodexSettingsOutcome::NextTurn { message } => self.settle_selection(
                run_id,
                host_epoch,
                match message {
                    Some(message) => request.failed(message),
                    None => request,
                },
                AgentChatSelectionApplication::NextTurn,
            ),
        }
    }

    fn settle_selection(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        request: SelectionRequest,
        outcome: AgentChatSelectionApplication,
    ) -> Result<(), RuntimeError> {
        let binding = self.binding(run_id)?;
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

    fn binding(&mut self, run_id: &str) -> Result<&mut super::Binding, RuntimeError> {
        self.active.get_mut(run_id).ok_or_else(missing_binding)
    }
}
