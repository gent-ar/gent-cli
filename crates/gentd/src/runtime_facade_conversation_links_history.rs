use gent_ports::ConversationHistoryLedger;
use gent_protocol::{
    AgentChatIntentFrame,
    conversation_links::{
        ConversationHistoryRead, ConversationHistoryReply, ConversationLinkRequestError,
    },
};
use gent_types::conversation_delegation::{
    MAX_CONVERSATION_HISTORY_BYTES, MIN_CONVERSATION_HISTORY_BYTES,
};

use super::{RuntimeFacade, ledger_error, link_error};
use crate::agent_chat_intent_error::AgentChatIntentError;

impl RuntimeFacade {
    pub(super) fn read_conversation_history(
        &self,
        read: &ConversationHistoryRead,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let from = &read.from_conversation_id;
        self.thread_state(from)?;
        let target = read.target_conversation_id.as_ref().unwrap_or(from);
        let readable = self
            .conversation_links()?
            .conversation_history_readable(&from.0, &target.0)
            .map_err(ledger_error)?;
        if !readable {
            return Err(link_error(ConversationLinkRequestError::HistoryOutOfScope));
        }
        let max_bytes = read
            .max_bytes
            .unwrap_or(MAX_CONVERSATION_HISTORY_BYTES)
            .clamp(
                MIN_CONVERSATION_HISTORY_BYTES,
                MAX_CONVERSATION_HISTORY_BYTES,
            );
        let page = self
            .conversation_links()?
            .conversation_history_page(&target.0, read.before_ordinal, max_bytes as usize)
            .map_err(ledger_error)?;
        Ok(vec![AgentChatIntentFrame::ConversationHistory(
            ConversationHistoryReply {
                request_id: read.request_id.clone(),
                page,
            },
        )])
    }
}
