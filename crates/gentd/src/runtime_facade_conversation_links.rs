use gent_ports::{ConversationLinkLedger, LedgerError};
use gent_protocol::{
    AgentChatIntentFrame,
    agent_chat_commands::{AgentChatCommandFrame, CommandOutcome},
    conversation_links::{
        ConversationLinkRequestError, is_conversation_link_frame,
        validate_conversation_link_request,
    },
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatRequestId, ConversationActivityScope,
    ConversationThreadState, HostEpoch, LinkedConversationSummary, LinkedConversations,
    MAX_CONVERSATION_LABEL_BYTES, Receipt, ReceiptId,
    conversation_names::{
        MAX_WORKSPACE_PEERS, WorkspacePeer, conversation_name, distinguish_names,
    },
};

use super::RuntimeFacade;
use crate::{agent_chat_intent_error::AgentChatIntentError, api::RuntimeApi};

#[path = "runtime_facade_conversation_links_authority.rs"]
mod authority;
#[path = "runtime_facade_conversation_links_creation.rs"]
mod creation;
#[path = "runtime_facade_conversation_links_delivery.rs"]
mod delivery;
#[path = "runtime_facade_conversation_links_history.rs"]
mod history;
#[path = "runtime_facade_conversation_links_selection.rs"]
mod selection;
#[path = "runtime_facade_conversation_links_wakes.rs"]
mod wakes;

impl RuntimeFacade {
    pub(super) fn conversation_link_intent(
        &self,
        frame: &AgentChatIntentFrame,
    ) -> Result<Option<Vec<AgentChatIntentFrame>>, AgentChatIntentError> {
        if !is_conversation_link_frame(frame) {
            return Ok(None);
        }
        validate_conversation_link_request(frame).map_err(link_error)?;
        match frame {
            AgentChatIntentFrame::CreateLinkedConversation(create) => {
                self.create_linked_conversation(create).map(Some)
            }
            AgentChatIntentFrame::ReadConversationHistory(read) => {
                self.read_conversation_history(read).map(Some)
            }
            AgentChatIntentFrame::SendToConversation {
                request_id,
                receipt_id,
                from_conversation_id,
                target_conversation_id,
                message,
            } => self
                .send_to_conversation(
                    request_id,
                    receipt_id,
                    from_conversation_id,
                    target_conversation_id,
                    message,
                )
                .map(Some),
            AgentChatIntentFrame::WaitForConversations {
                request_id,
                from_conversation_id,
                conversation_ids,
                timeout_seconds,
            } => self
                .wait_for_conversations(
                    request_id,
                    from_conversation_id,
                    conversation_ids,
                    *timeout_seconds,
                )
                .map(Some),
            AgentChatIntentFrame::ListLinkedConversations {
                request_id,
                conversation_id,
            } => self
                .list_linked_conversations(request_id, conversation_id)
                .map(Some),
            _ => Err("conversation link response frames are server-only".into()),
        }
    }

    fn deliver_linked_prompt(
        &self,
        (request_id, receipt_id): (AgentChatRequestId, ReceiptId),
        conversation_id: &AgentChatConversationId,
        text: &str,
        queued: bool,
    ) -> Result<(Receipt, String), AgentChatIntentError> {
        if let Some((name, arguments)) = gent_types::slash_command(text) {
            let ids = (request_id, receipt_id);
            let target = Some(conversation_id.clone());
            return match self.invoke_command(ids, target, None, name, arguments, true)? {
                AgentChatCommandFrame::CommandInvoked {
                    receipt,
                    outcome: CommandOutcome::Delivered { message_id, .. },
                    ..
                } => Ok((receipt, message_id)),
                _ => Err("the command did not start a turn".into()),
            };
        }
        let (conversation_id, text, attachment_ids) =
            (conversation_id.clone(), text.to_owned(), Vec::new());
        let prompt = if queued {
            AgentChatIntentFrame::QueuePrompt {
                request_id,
                receipt_id,
                conversation_id,
                text,
                attachment_ids,
            }
        } else {
            AgentChatIntentFrame::SendPrompt {
                request_id,
                receipt_id,
                conversation_id,
                text,
                attachment_ids,
            }
        };
        match self.agent_chat_intent(prompt)?.into_iter().next() {
            Some(AgentChatIntentFrame::Accepted {
                receipt,
                message_id,
                ..
            }) => Ok((receipt, message_id)),
            _ => Err("the linked prompt was not accepted".into()),
        }
    }

    fn list_linked_conversations(
        &self,
        request_id: &AgentChatRequestId,
        conversation_id: &AgentChatConversationId,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let links = self.conversation_links()?;
        let mut name = name_of(&self.thread_state(conversation_id)?);
        let mut parent = links
            .read_conversation_parent(&conversation_id.0)
            .map_err(ledger_error)?
            .map(|link| self.summarize(&link.parent_conversation_id, link.label))
            .transpose()?;
        let mut children = links
            .read_conversation_children(&conversation_id.0)
            .map_err(ledger_error)?
            .into_iter()
            .map(|link| self.summarize(&link.child_conversation_id, link.label))
            .collect::<Result<Vec<_>, _>>()?;
        let mut workspace_peers = links
            .workspace_peers(&conversation_id.0, MAX_WORKSPACE_PEERS)
            .map_err(ledger_error)?
            .into_iter()
            .map(|peer| self.peer(peer))
            .collect::<Result<Vec<_>, _>>()?;
        distinguish_names(
            std::iter::once((conversation_id.0.as_str(), &mut name))
                .chain(
                    parent
                        .iter_mut()
                        .chain(&mut children)
                        .map(|chat| (chat.conversation_id.as_str(), &mut chat.name)),
                )
                .chain(
                    workspace_peers
                        .iter_mut()
                        .map(|peer| (peer.conversation_id.as_str(), &mut peer.name)),
                ),
        );
        let carried_from = links
            .carried_from(&conversation_id.0)
            .map_err(ledger_error)?;
        Ok(vec![AgentChatIntentFrame::ConversationLinks {
            request_id: request_id.clone(),
            conversation_id: conversation_id.clone(),
            links: LinkedConversations {
                name,
                parent,
                children,
                workspace_peers,
                carried_from,
            },
        }])
    }

    fn summarize(
        &self,
        conversation_id: &str,
        label: String,
    ) -> Result<LinkedConversationSummary, AgentChatIntentError> {
        let state = self.thread_state(&AgentChatConversationId(conversation_id.to_owned()))?;
        Ok(LinkedConversationSummary {
            name: name_of(&state),
            conversation_id: state.conversation_id,
            label,
            phase: state.phase,
            last_activity_unix_seconds: state.last_activity_unix_seconds,
            worktree: state.worktree,
        })
    }

    fn peer(&self, conversation_id: String) -> Result<WorkspacePeer, AgentChatIntentError> {
        let state = self.thread_state(&AgentChatConversationId(conversation_id))?;
        Ok(WorkspacePeer {
            name: name_of(&state),
            conversation_id: state.conversation_id,
            phase: state.phase,
            last_activity_unix_seconds: state.last_activity_unix_seconds,
        })
    }

    pub(super) fn conversation_label(&self, conversation_id: &str) -> String {
        if let Some(links) = self.conversation_links.as_ref()
            && let Ok(Some(link)) = links.read_conversation_parent(conversation_id)
        {
            return link.label;
        }
        self.agent_chat_reads
            .as_ref()
            .and_then(|reads| reads.detail(conversation_id).ok())
            .and_then(|detail| detail.summary.title)
            .map(|title| gent_types::bounded_excerpt(title.trim(), MAX_CONVERSATION_LABEL_BYTES))
            .unwrap_or_default()
    }

    pub(super) fn conversation_links(&self) -> Result<&SqliteLedger, AgentChatIntentError> {
        self.conversation_links.as_ref().ok_or_else(|| {
            "conversation links are unavailable while gentd is observer-disabled".into()
        })
    }

    pub(super) fn thread_state(
        &self,
        conversation_id: &AgentChatConversationId,
    ) -> Result<ConversationThreadState, AgentChatIntentError> {
        self.conversation_links()?
            .read_conversation_thread_state(&conversation_id.0)
            .map_err(ledger_error)?
            .ok_or_else(|| link_error(ConversationLinkRequestError::UnknownConversation))
    }
}

fn name_of(state: &ConversationThreadState) -> Option<String> {
    state.title.as_deref().and_then(conversation_name)
}

pub(super) fn scope_for(
    state: &ConversationThreadState,
    host_epoch: HostEpoch,
) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: state.conversation_id.clone(),
        run_id: state.run_id.clone(),
        turn_id: state.fact_turn_id(),
        host_epoch,
        cursor: 0,
    }
}

pub(super) fn link_error(error: ConversationLinkRequestError) -> AgentChatIntentError {
    AgentChatIntentError {
        code: error.code(),
        message: error.to_string(),
        details: None,
    }
}

fn ledger_error(error: LedgerError) -> AgentChatIntentError {
    error.to_string().into()
}
