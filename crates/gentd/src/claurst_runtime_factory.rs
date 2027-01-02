use std::sync::Arc;

use async_trait::async_trait;
use gent_runtime::conversation_summary_scheduler::CompletedTurn;
use gent_types::{AgentChatPromptSaved, AttachmentMetadata};

#[path = "claurst_context_summarizer.rs"]
mod summarizer;
#[cfg(test)]
pub(crate) use summarizer::ContextSummary;
pub(crate) use summarizer::{
    ContextSummarizer, LlamaContextSummarizer, LlamaSummaryEndpoint, LocalContextWindow,
};

pub(crate) const CLAURST_CONVERSATION_CAPACITY: usize = 3;

#[async_trait]
pub(crate) trait ClaurstRuntimeFactory: Send + Sync + std::fmt::Debug + 'static {
    async fn ensure_for_prompt(
        &self,
        saved: &AgentChatPromptSaved,
        busy: &[String],
    ) -> Result<(), String>;
    async fn warm(
        &self,
        _conversation_id: &str,
        _run_id: &str,
        _busy: &[String],
    ) -> Result<(), String> {
        Ok(())
    }
    fn after_prompt_completed(&self, _: CompletedTurn) {}
    async fn reap_idle(&self, _now: std::time::Instant, _busy: &[String]) -> Result<(), String> {
        Ok(())
    }
    async fn after_prompt_failed(&self, _: &str, _: gent_types::ToolPhase) -> Result<(), String> {
        Ok(())
    }
    async fn context_summarizer(
        &self,
        _conversation_id: &str,
    ) -> Option<Arc<dyn ContextSummarizer>> {
        None
    }
    async fn prompt_attachments(
        &self,
        metadata: &[AttachmentMetadata],
    ) -> Result<Vec<gent_ports::ClaurstPromptAttachment>, String> {
        if metadata.is_empty() {
            Ok(Vec::new())
        } else {
            Err("selected Claurst runtime cannot project attachments".into())
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ReadyClaurstRuntime;

#[async_trait]
impl ClaurstRuntimeFactory for ReadyClaurstRuntime {
    async fn ensure_for_prompt(
        &self,
        _: &AgentChatPromptSaved,
        _: &[String],
    ) -> Result<(), String> {
        Ok(())
    }
}
