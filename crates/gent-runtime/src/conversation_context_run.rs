use gent_ports::{ConversationContentReader, TranscriptLedger};
use gent_types::{
    AgentChatConversationId, AgentChatRunContext, ContextPolicy, FrozenConversationContext,
};

use super::{ConversationContextArtifactService, ConversationContextRequest, invariant};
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
            preserve,
        )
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
