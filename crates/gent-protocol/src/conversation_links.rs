use gent_types::{
    MAX_CONVERSATION_WAIT_SECONDS, MAX_CONVERSATION_WAIT_TARGETS, valid_conversation_label,
};

use crate::AgentChatIntentFrame;

#[path = "conversation_link_frames.rs"]
mod frames;
pub use frames::{ConversationHistoryRead, ConversationHistoryReply, LinkedConversationCreate};

pub const CONVERSATION_LINKS_CAPABILITY: &str = "conversation-links-v1";

#[must_use]
pub fn is_conversation_link_frame(frame: &AgentChatIntentFrame) -> bool {
    matches!(
        frame,
        AgentChatIntentFrame::CreateLinkedConversation(_)
            | AgentChatIntentFrame::SendToConversation { .. }
            | AgentChatIntentFrame::WaitForConversations { .. }
            | AgentChatIntentFrame::ListLinkedConversations { .. }
            | AgentChatIntentFrame::LinkedConversationCreated { .. }
            | AgentChatIntentFrame::ConversationMessageDelivered { .. }
            | AgentChatIntentFrame::ConversationWaitSettled { .. }
            | AgentChatIntentFrame::ConversationLinks { .. }
            | AgentChatIntentFrame::ReadConversationHistory(_)
            | AgentChatIntentFrame::ConversationHistory(_)
    )
}

pub fn validate_conversation_link_request(
    frame: &AgentChatIntentFrame,
) -> Result<(), ConversationLinkRequestError> {
    match frame {
        AgentChatIntentFrame::CreateLinkedConversation(create) => {
            if create.parent_conversation_id.0.trim().is_empty() {
                return Err(ConversationLinkRequestError::UnknownConversation);
            }
            if !valid_conversation_label(&create.label) {
                return Err(ConversationLinkRequestError::InvalidLabel);
            }
            let prompt = create.prompt.as_deref();
            if prompt.is_some_and(|text| text.trim().is_empty())
                || prompt.is_none() && (create.wait_seconds.is_some() || create.wake_parent)
            {
                return Err(ConversationLinkRequestError::EmptyMessage);
            }
            Ok(())
        }
        AgentChatIntentFrame::SendToConversation {
            from_conversation_id,
            target_conversation_id,
            message,
            ..
        } => {
            if from_conversation_id == target_conversation_id {
                return Err(ConversationLinkRequestError::SelfTargeted);
            }
            if message.trim().is_empty() {
                return Err(ConversationLinkRequestError::EmptyMessage);
            }
            Ok(())
        }
        AgentChatIntentFrame::WaitForConversations {
            from_conversation_id,
            conversation_ids,
            ..
        } => {
            if conversation_ids.is_empty() || conversation_ids.len() > MAX_CONVERSATION_WAIT_TARGETS
            {
                return Err(ConversationLinkRequestError::InvalidTargetCount);
            }
            if conversation_ids
                .iter()
                .any(|target| target == from_conversation_id)
            {
                return Err(ConversationLinkRequestError::SelfTargeted);
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[must_use]
pub const fn bounded_wait_seconds(requested: u32) -> u32 {
    if requested > MAX_CONVERSATION_WAIT_SECONDS {
        MAX_CONVERSATION_WAIT_SECONDS
    } else {
        requested
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ConversationLinkRequestError {
    #[error("a conversation cannot address or await itself")]
    SelfTargeted,
    #[error("a linked conversation needs a short nonempty label")]
    InvalidLabel,
    #[error("a cross-conversation message cannot be empty")]
    EmptyMessage,
    #[error("a wait must name between one and sixteen conversations")]
    InvalidTargetCount,
    #[error("the named conversation is unknown")]
    UnknownConversation,
    #[error("a chat three levels below its root cannot create more chats")]
    DepthExceeded,
    #[error(
        "eight chats are already working under this root chat; wait for one to finish or stop one"
    )]
    ConcurrencyExceeded,
    #[error("a chat cannot act with broader permissions than the chat that directs it")]
    PermissionExceeded,
    #[error("a chat can read only its own history and that of the chats above it")]
    HistoryOutOfScope,
}

impl ConversationLinkRequestError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SelfTargeted => "conversationSelfTargeted",
            Self::InvalidLabel => "conversationLabelInvalid",
            Self::EmptyMessage => "conversationMessageEmpty",
            Self::InvalidTargetCount => "conversationWaitTargetsInvalid",
            Self::UnknownConversation => "conversationNotFound",
            Self::DepthExceeded => "conversationDepthExceeded",
            Self::ConcurrencyExceeded => "conversationConcurrencyExceeded",
            Self::PermissionExceeded => "conversationPermissionExceeded",
            Self::HistoryOutOfScope => "conversationHistoryOutOfScope",
        }
    }
}

#[cfg(test)]
#[path = "conversation_links_tests.rs"]
mod tests;
