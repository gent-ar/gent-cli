use std::time::{Duration, Instant};

use gent_ports::ConversationLinkLedger;
use gent_protocol::{AgentChatIntentFrame, conversation_links::bounded_wait_seconds};
use gent_types::{
    AgentChatConversationId, AgentChatRequestId, AgentChatRunId, AwaitedConversation,
    ConversationActivityFact, ConversationMessageDelivery, ConversationWaitResult,
    ConversationWaitTarget, MAX_CONVERSATION_MESSAGE_PREVIEW_BYTES,
    MAX_CONVERSATION_RUN_REPLY_BYTES, MAX_CONVERSATION_WAIT_REPLY_BYTES, ReceiptId,
    bounded_excerpt,
};

use super::{RuntimeFacade, require_same_workspace, scope_for};
use crate::{agent_chat_intent_error::AgentChatIntentError, api::RuntimeApi};

const STOPPED_CHILD_SETTLE: Duration = Duration::from_secs(30);

impl RuntimeFacade {
    pub(super) fn send_to_conversation(
        &self,
        request_id: &AgentChatRequestId,
        receipt_id: &ReceiptId,
        from_conversation_id: &AgentChatConversationId,
        target_conversation_id: &AgentChatConversationId,
        message: &str,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let from = self.thread_state(from_conversation_id)?;
        let target = self.thread_state(target_conversation_id)?;
        require_same_workspace(&from, &target)?;
        let delivery = if target.is_running() {
            ConversationMessageDelivery::Steered
        } else {
            ConversationMessageDelivery::Queued
        };
        let accepted = self.agent_chat_intent(match delivery {
            ConversationMessageDelivery::Queued => AgentChatIntentFrame::SendPrompt {
                request_id: AgentChatRequestId(format!("linked-send-{}", request_id.0)),
                receipt_id: receipt_id.clone(),
                conversation_id: target_conversation_id.clone(),
                text: message.to_owned(),
                attachment_ids: Vec::new(),
            },
            ConversationMessageDelivery::Steered => AgentChatIntentFrame::QueuePrompt {
                request_id: AgentChatRequestId(format!("linked-send-{}", request_id.0)),
                receipt_id: receipt_id.clone(),
                conversation_id: target_conversation_id.clone(),
                text: message.to_owned(),
                attachment_ids: Vec::new(),
            },
        })?;
        let Some(AgentChatIntentFrame::Accepted {
            receipt,
            message_id,
            ..
        }) = accepted.into_iter().next()
        else {
            return Err("cross-conversation message was not accepted".into());
        };
        let host_epoch = self.host_epoch()?;
        self.conversation_links()?
            .append_conversation_orchestration_fact(
                &ConversationActivityFact::ConversationMessageSent {
                    scope: scope_for(&from, host_epoch),
                    target_conversation_id: target_conversation_id.0.clone(),
                    target_label: self.conversation_label(&target_conversation_id.0),
                    delivery,
                    preview: bounded_excerpt(message, MAX_CONVERSATION_MESSAGE_PREVIEW_BYTES),
                },
                &format!("send:{}", request_id.0),
            )
            .map_err(|error| AgentChatIntentError::from(error.to_string()))?;
        Ok(vec![AgentChatIntentFrame::ConversationMessageDelivered {
            request_id: request_id.clone(),
            receipt,
            from_conversation_id: from_conversation_id.clone(),
            target_conversation_id: target_conversation_id.clone(),
            delivery,
            message_id,
        }])
    }

    pub(super) fn wait_for_conversations(
        &self,
        request_id: &AgentChatRequestId,
        from_conversation_id: &AgentChatConversationId,
        conversation_ids: &[AgentChatConversationId],
        timeout_seconds: u32,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let from = self.thread_state(from_conversation_id)?;
        for conversation_id in conversation_ids {
            let target = self.thread_state(conversation_id)?;
            require_same_workspace(&from, &target)?;
        }
        let deadline =
            Instant::now() + Duration::from_secs(u64::from(bounded_wait_seconds(timeout_seconds)));
        let ledger = self.conversation_links()?;
        let mut seen = ledger.commit_count();
        let mut results = self.probe(conversation_ids, MAX_CONVERSATION_WAIT_REPLY_BYTES)?;
        while !results.iter().all(|result| result.target.is_settled())
            && ledger.wait_for_commit(&mut seen, deadline)
        {
            results = self.probe(conversation_ids, MAX_CONVERSATION_WAIT_REPLY_BYTES)?;
        }
        let timed_out = !results.iter().all(|result| result.target.is_settled());
        let host_epoch = self.host_epoch()?;
        self.conversation_links()?
            .append_conversation_orchestration_fact(
                &ConversationActivityFact::ConversationWaitSettled {
                    scope: scope_for(&from, host_epoch),
                    targets: results
                        .iter()
                        .map(|result| result.target.clone())
                        .collect::<Vec<_>>(),
                    timed_out,
                },
                &format!("wait:{}", request_id.0),
            )
            .map_err(|error| AgentChatIntentError::from(error.to_string()))?;
        Ok(vec![AgentChatIntentFrame::ConversationWaitSettled {
            request_id: request_id.clone(),
            from_conversation_id: from_conversation_id.clone(),
            results,
            timed_out,
        }])
    }

    pub(super) fn await_linked(
        &self,
        request_id: &AgentChatRequestId,
        parent: &AgentChatConversationId,
        child: &AgentChatConversationId,
        since: u64,
        timeout_seconds: u32,
    ) -> Result<AwaitedConversation, AgentChatIntentError> {
        let ledger = self.conversation_links()?;
        let mut deadline =
            Instant::now() + Duration::from_secs(u64::from(bounded_wait_seconds(timeout_seconds)));
        let mut seen = ledger.commit_count();
        let mut stopped = false;
        loop {
            let halted = ledger
                .conversation_halted_since(&parent.0, since)
                .map_err(|error| AgentChatIntentError::from(error.to_string()))?;
            if halted && !stopped {
                stopped = true;
                deadline = Instant::now() + STOPPED_CHILD_SETTLE;
                self.stop_linked(request_id, child)?;
            }
            let result = self
                .probe(
                    std::slice::from_ref(child),
                    MAX_CONVERSATION_RUN_REPLY_BYTES,
                )?
                .remove(0);
            let timed_out = !result.target.is_settled();
            if !timed_out || !ledger.wait_for_commit(&mut seen, deadline) {
                return Ok(AwaitedConversation { result, timed_out });
            }
        }
    }

    fn stop_linked(
        &self,
        request_id: &AgentChatRequestId,
        child: &AgentChatConversationId,
    ) -> Result<(), AgentChatIntentError> {
        let state = self.thread_state(child)?;
        if !state.is_running() {
            return Ok(());
        }
        if let Err(error) = self.agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId(format!("linked-stop-{}", request_id.0)),
            receipt_id: ReceiptId(format!("linked-stop-receipt-{}", request_id.0)),
            conversation_id: child.clone(),
            run_id: AgentChatRunId(state.run_id),
            expected_turn_id: None,
        }) {
            eprintln!(
                "linked conversation {} was not stopped with its parent: {}",
                child.0, error.message
            );
        }
        Ok(())
    }

    fn probe(
        &self,
        conversation_ids: &[AgentChatConversationId],
        reply_bytes: usize,
    ) -> Result<Vec<ConversationWaitResult>, AgentChatIntentError> {
        conversation_ids
            .iter()
            .map(|conversation_id| {
                let state = self.thread_state(conversation_id)?;
                let label = self.conversation_label(&state.conversation_id);
                Ok(ConversationWaitResult {
                    target: ConversationWaitTarget {
                        conversation_id: state.conversation_id,
                        label,
                        phase: state.phase,
                    },
                    reply: state
                        .last_assistant_text
                        .map(|text| bounded_excerpt(&text, reply_bytes)),
                })
            })
            .collect()
    }
}
