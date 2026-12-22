use gent_ports::{ConversationContentReader, TranscriptLedger};
use gent_types::{
    AgentChatConversationId, AgentChatRunContext, ContextPolicy, ConversationContentEntry,
    FrozenConversationContext,
};

use super::{
    ConversationContextArtifactService, ConversationContextRequest, MAX_ENTRIES, invariant,
};
use crate::RuntimeError;

impl<L: ConversationContentReader + TranscriptLedger> ConversationContextArtifactService<L> {
    pub fn project_run_before_message(
        &self,
        run: &AgentChatRunContext,
        message_id: &str,
    ) -> Result<FrozenConversationContext, RuntimeError> {
        let ordinal = self.message_ordinal(&run.conversation_id, message_id)?;
        let preserve = run.context_policy == ContextPolicy::Preserve;
        let inherited_through = if preserve {
            run.context_through_ordinal
        } else {
            0
        };
        self.preserved(
            &ConversationContextRequest {
                conversation_id: run.conversation_id.clone(),
                context_policy: ContextPolicy::Preserve,
                context_through_ordinal: ordinal.saturating_sub(1),
            },
            &|entry| entry.ordinal <= inherited_through || entry.run_id == run.run_id.0,
            (!preserve).then_some(run.run_id.0.as_str()),
        )
    }

    pub(super) fn preserved(
        &self,
        request: &ConversationContextRequest,
        keep: &dyn Fn(&ConversationContentEntry) -> bool,
        only_run: Option<&str>,
    ) -> Result<FrozenConversationContext, RuntimeError> {
        let (entries, exhausted) = if request.context_through_ordinal == 0 {
            (Vec::new(), true)
        } else {
            let (mut entries, exhausted) = self.entries(request, MAX_ENTRIES)?;
            entries.retain(|entry| keep(entry));
            (entries, exhausted)
        };
        self.artifact(
            request,
            entries,
            only_run.is_none(),
            None,
            !exhausted,
            self.open_task_list(&request.conversation_id, only_run)?,
        )
    }

    pub(super) fn open_task_list(
        &self,
        conversation_id: &AgentChatConversationId,
        only_run: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        let facts = self.reader.conversation_task_facts(&conversation_id.0)?;
        Ok(gent_core::open_task_list(facts.iter().filter(|fact| {
            only_run.is_none_or(|run| fact.scope().run_id == run)
        })))
    }

    pub(super) fn message_ordinal(
        &self,
        conversation_id: &AgentChatConversationId,
        message_id: &str,
    ) -> Result<u64, RuntimeError> {
        self.reader
            .conversation_message_ordinal(&conversation_id.0, message_id)?
            .filter(|ordinal| *ordinal != 0)
            .ok_or_else(|| invariant("conversation context message is unavailable"))
    }
}
