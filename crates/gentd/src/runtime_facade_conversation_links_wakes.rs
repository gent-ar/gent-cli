use std::time::Duration;

use gent_ports::{ConversationDelegationLedger, ConversationWake, LedgerError};
use gent_protocol::AgentChatIntentFrame;
use gent_types::{AgentChatConversationId, AgentChatRequestId, AgentChatRunId, ReceiptId};

use super::{RuntimeFacade, ledger_error};
use crate::{
    agent_chat_api::{PromptCommitWake, PromptWake},
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    ordinary_lifecycle_control::OrdinaryLifecycleControl,
    workspace_git_gate::occupancy,
};

const WAKE_INTERVAL: Duration = Duration::from_millis(500);

impl RuntimeFacade {
    pub(crate) async fn run_linked_wakes(self, control: OrdinaryLifecycleControl) {
        let mut handled = None;
        loop {
            tokio::select! {
                () = control.shutdown_requested() => return,
                () = tokio::time::sleep(WAKE_INTERVAL) => {}
            }
            let runtime = self.clone();
            handled = match tokio::task::spawn_blocking(move || runtime.wake_since(handled)).await {
                Ok(Ok(commits)) => commits,
                Ok(Err(error)) => {
                    eprintln!("linked conversation wake failed: {}", error.message);
                    None
                }
                Err(_) => {
                    eprintln!("linked conversation wake task failed");
                    None
                }
            };
        }
    }

    fn wake_since(&self, handled: Option<u64>) -> Result<Option<u64>, AgentChatIntentError> {
        let commits = self.conversation_links()?.commit_count();
        if handled != Some(commits) {
            self.wake_delegators()?;
        }
        Ok(Some(commits))
    }

    pub(super) fn wake_delegators(&self) -> Result<(), AgentChatIntentError> {
        let Some(ingress) = &self.ordinary_prompt_ingress else {
            return Ok(());
        };
        let Ok(_permit) = ingress.acquire_prompt() else {
            return Ok(());
        };
        self.interrupt_halted_delegations()?;
        let ledger = self.conversation_links()?;
        for wake in ledger.due_conversation_wakes().map_err(ledger_error)? {
            let _admission = occupancy::admit_conversation(ledger, &wake.parent_conversation_id)
                .map_err(ledger_error)?;
            let saved = match ledger.submit_conversation_wake(&wake, self.host_epoch()?) {
                Ok(Some(saved)) => saved,
                Ok(None) => continue,
                Err(error) => {
                    self.report_undelivered(&wake, &error)?;
                    continue;
                }
            };
            let mut ingress = ingress.clone();
            if let Err(error) = ingress.wake_after_prompt_commit(PromptWake {
                conversation_id: AgentChatConversationId(wake.parent_conversation_id.clone()),
                run_id: saved.run_id,
                receipt_id: saved.receipt.receipt_id,
                disposition: saved.disposition,
            }) {
                eprintln!(
                    "conversation {} was not woken for its settled chats: {error}",
                    wake.parent_conversation_id
                );
            }
        }
        Ok(())
    }

    fn report_undelivered(
        &self,
        wake: &ConversationWake,
        error: &LedgerError,
    ) -> Result<(), AgentChatIntentError> {
        eprintln!(
            "conversation {} was not told that its chats settled: {error}",
            wake.parent_conversation_id
        );
        if matches!(error, LedgerError::Busy(_)) {
            return Ok(());
        }
        let children: Vec<_> = wake
            .settled
            .iter()
            .map(|child| child.conversation_id.as_str())
            .collect();
        self.conversation_links()?
            .disarm_conversation_wakes(&wake.parent_conversation_id, &children)
            .map_err(ledger_error)
    }

    pub(super) fn interrupt_halted_delegations(&self) -> Result<(), AgentChatIntentError> {
        let halted = self
            .conversation_links()?
            .take_halted_delegations()
            .map_err(ledger_error)?;
        self.interrupt_each(&halted);
        Ok(())
    }

    pub(crate) fn halt_idle_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<bool, AgentChatIntentError> {
        let halted = self
            .transcript_import_ledger
            .halt_idle_conversation(conversation_id)
            .map_err(ledger_error)?;
        self.interrupt_each(&halted);
        Ok(!halted.is_empty())
    }

    fn interrupt_each(&self, halted: &[String]) {
        for child in halted {
            if let Err(error) = self.interrupt_linked(child) {
                eprintln!(
                    "linked conversation {child} was not stopped with its parent: {}",
                    error.message
                );
            }
        }
    }

    fn interrupt_linked(&self, child: &str) -> Result<(), AgentChatIntentError> {
        let conversation_id = AgentChatConversationId(child.to_owned());
        let state = self.thread_state(&conversation_id)?;
        if !state.is_running() {
            return Ok(());
        }
        let receipt_id = ReceiptId::new();
        self.agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId(format!("linked-stop-{}", receipt_id.0)),
            receipt_id,
            conversation_id,
            run_id: AgentChatRunId(state.run_id),
            expected_turn_id: None,
        })
        .map(|_| ())
    }
}

#[cfg(test)]
#[path = "runtime_facade_conversation_links_wakes_tests.rs"]
mod tests;
