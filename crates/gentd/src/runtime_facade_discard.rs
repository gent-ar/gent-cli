use gent_protocol::AgentChatIntentFrame;
use gent_runtime::RuntimeError;

use super::RuntimeFacade;
use crate::agent_chat_intent_error::AgentChatIntentError;

impl RuntimeFacade {
    pub(super) fn discard_intent(
        &self,
        frame: &AgentChatIntentFrame,
    ) -> Result<Option<AgentChatIntentFrame>, AgentChatIntentError> {
        let AgentChatIntentFrame::DiscardConversation(discard) = frame else {
            return Ok(None);
        };
        let ledger = &self.transcript_import_ledger;
        let conversation_id = &discard.conversation_id.0;
        let discarded = ledger
            .discard_temporary_conversation(conversation_id)
            .map_err(RuntimeError::from)?;
        let purge = || ledger.purge_discarded_conversation(conversation_id);
        let purged = match &self.ordinary_prompt_ingress {
            _ if !discarded => Some(Ok(())),
            None => Some(purge()),
            Some(ingress) => ingress.release_discarded(conversation_id, purge)?,
        };
        match purged {
            Some(purged) => purged.map_err(RuntimeError::from)?,
            None => eprintln!(
                "gentd will remove discarded conversation {conversation_id} at its next start"
            ),
        }
        Ok(Some(AgentChatIntentFrame::ConversationDiscarded(
            discard.clone(),
        )))
    }
}
