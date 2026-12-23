use async_trait::async_trait;
use gent_ports::AgentChatReadLedger;
use gent_store::SqliteLedger;
use gent_types::{AgentChatPromptSaved, AgentChatProvider};

use super::{OrdinaryPromptIngress, PromptCommitWake, PromptWake};

#[async_trait]
pub(super) trait StandaloneHeldRecovery: Send + Sync + std::fmt::Debug {
    fn take_storage_retry(&self) -> bool;
    async fn recover(&self) -> Result<(), String>;
}

fn wake(prompt: AgentChatPromptSaved) -> PromptWake {
    PromptWake {
        conversation_id: gent_types::AgentChatConversationId(prompt.message.conversation_id),
        run_id: prompt.run_id,
        receipt_id: prompt.receipt.receipt_id,
        disposition: prompt.disposition,
    }
}

impl<L: AgentChatReadLedger + Clone + 'static> OrdinaryPromptIngress<L> {
    pub(super) fn release_provider_holds(&self) {
        if let Err(error) = self.wake_provider_holds() {
            eprintln!("prompts held for a provider install were not released: {error}");
        }
    }

    fn wake_provider_holds(&self) -> Result<(), String> {
        let Some(readiness) = &self.standalone_readiness else {
            return Ok(());
        };
        let mut after = String::new();
        loop {
            let page = readiness.awaiting_prompts(&after)?;
            if page.is_empty() {
                return Ok(());
            }
            for prompt in page {
                after.clone_from(&prompt.message.message_id);
                let prompt = wake(prompt);
                if readiness.provider(&prompt)? != AgentChatProvider::Claurst {
                    self.clone().wake_after_prompt_commit(prompt)?;
                }
            }
        }
    }
}

#[async_trait]
impl StandaloneHeldRecovery for OrdinaryPromptIngress<SqliteLedger> {
    fn take_storage_retry(&self) -> bool {
        self.standalone_readiness
            .as_ref()
            .is_some_and(|readiness| readiness.take_storage_retry())
    }

    async fn recover(&self) -> Result<(), String> {
        let Some(readiness) = &self.standalone_readiness else {
            return Ok(());
        };
        let mut after = String::new();
        loop {
            let held = readiness.clone();
            let cursor = after.clone();
            let page = tokio::task::spawn_blocking(move || held.awaiting_prompts(&cursor))
                .await
                .map_err(|_| "held prompt recovery read failed")??;
            if page.is_empty() {
                return Ok(());
            }
            for prompt in page {
                after.clone_from(&prompt.message.message_id);
                self.clone().wake_after_prompt_commit(wake(prompt))?;
            }
        }
    }
}
