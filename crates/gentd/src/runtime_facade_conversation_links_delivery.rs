use std::time::{Duration, Instant};

use gent_ports::{ConversationDelegationLedger, ConversationLinkLedger};
use gent_protocol::{AgentChatIntentFrame, conversation_links::bounded_wait_seconds};
use gent_types::{
    AgentChatConversationId, AgentChatRequestId, AwaitedConversation, ConversationActivityFact,
    ConversationMessageDelivery, ConversationWaitResult, ConversationWaitTarget, DurableTurnPhase,
    HostEpoch, MAX_CONVERSATION_MESSAGE_PREVIEW_BYTES, MAX_CONVERSATION_RUN_REPLY_BYTES,
    MAX_CONVERSATION_WAIT_REPLY_BYTES, ReceiptId, bounded_excerpt,
};

use super::{RuntimeFacade, ledger_error, scope_for};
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
        self.require_addressable(&from, &target)?;
        if self.is_child_of(&target.conversation_id, &from.conversation_id)? {
            let directed = self.linked_summary(&target.conversation_id)?;
            let director = self.linked_summary(&from.conversation_id)?;
            self.linked_authority(&directed, &target)?
                .require_within(&self.linked_authority(&director, &from)?)?;
        }
        let (delivery, start) = if target.is_running() {
            (ConversationMessageDelivery::Steered, None)
        } else if self.ancestors(&target.conversation_id)?.is_empty() {
            (ConversationMessageDelivery::Queued, None)
        } else {
            (
                ConversationMessageDelivery::Queued,
                Some(self.reserve_linked_start(&target.conversation_id)?),
            )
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
        drop(start);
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
            .map_err(ledger_error)?;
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
            self.require_addressable(&from, &target)?;
        }
        let deadline =
            Instant::now() + Duration::from_secs(u64::from(bounded_wait_seconds(timeout_seconds)));
        let ledger = self.conversation_links()?;
        let since = ledger
            .conversation_projection_head()
            .map_err(ledger_error)?;
        let mut seen = ledger.commit_count();
        let mut message_waiting = false;
        let results = loop {
            let settled = ledger
                .conversations_settled(conversation_ids)
                .map_err(ledger_error)?;
            if !settled
                && !ledger
                    .conversation_halted_since(&from_conversation_id.0, since)
                    .map_err(ledger_error)?
            {
                message_waiting = ledger
                    .message_joins_since(&from_conversation_id.0, since)
                    .map_err(ledger_error)?;
                if !message_waiting && ledger.wait_for_commit(&mut seen, deadline) {
                    continue;
                }
            }
            let results = self.probe(conversation_ids, MAX_CONVERSATION_WAIT_REPLY_BYTES)?;
            if !settled || results.iter().all(|result| result.target.is_settled()) {
                break results;
            }
        };
        let timed_out =
            !message_waiting && !results.iter().all(|result| result.target.is_settled());
        let host_epoch = self.host_epoch()?;
        self.collect_delegations(&from.conversation_id, &results, host_epoch, since)?;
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
            .map_err(ledger_error)?;
        Ok(vec![AgentChatIntentFrame::ConversationWaitSettled {
            request_id: request_id.clone(),
            from_conversation_id: from_conversation_id.clone(),
            results,
            timed_out,
            message_waiting,
        }])
    }

    pub(super) fn await_linked(
        &self,
        parent: &AgentChatConversationId,
        child: &AgentChatConversationId,
        since: u64,
        timeout_seconds: u32,
    ) -> Result<AwaitedConversation, AgentChatIntentError> {
        let ledger = self.conversation_links()?;
        let awaited = std::slice::from_ref(child);
        let mut deadline =
            Instant::now() + Duration::from_secs(u64::from(bounded_wait_seconds(timeout_seconds)));
        let mut seen = ledger.commit_count();
        let mut armed = false;
        loop {
            if !armed
                && ledger
                    .conversation_halted_since(&parent.0, since)
                    .map_err(ledger_error)?
            {
                armed = true;
                deadline = Instant::now() + STOPPED_CHILD_SETTLE;
                self.arm_wake(&child.0, since)?;
                self.interrupt_halted_delegations()?;
            }
            let settled = ledger
                .conversations_settled(awaited)
                .map_err(ledger_error)?;
            let message_waiting = !settled
                && !armed
                && ledger
                    .message_joins_since(&parent.0, since)
                    .map_err(ledger_error)?;
            if settled || message_waiting || !ledger.wait_for_commit(&mut seen, deadline) {
                let result = self
                    .probe(awaited, MAX_CONVERSATION_RUN_REPLY_BYTES)?
                    .remove(0);
                let answered = result.target.is_settled();
                if settled && !answered {
                    continue;
                }
                if !answered && !armed {
                    self.arm_wake(&child.0, since)?;
                }
                return Ok(AwaitedConversation {
                    result,
                    timed_out: !answered && !message_waiting,
                    message_waiting,
                });
            }
        }
    }

    fn collect_delegations(
        &self,
        parent: &str,
        results: &[ConversationWaitResult],
        host_epoch: HostEpoch,
        since: u64,
    ) -> Result<(), AgentChatIntentError> {
        let ledger = self.conversation_links()?;
        let (settled, working): (Vec<_>, Vec<_>) = results
            .iter()
            .map(|result| &result.target)
            .partition(|target| target.is_settled());
        let collected: Vec<_> = settled
            .iter()
            .map(|target| target.conversation_id.as_str())
            .collect();
        ledger
            .disarm_conversation_wakes(parent, &collected)
            .map_err(ledger_error)?;
        for target in working {
            if self.is_child_of(&target.conversation_id, parent)? {
                ledger
                    .arm_conversation_wake(&target.conversation_id, host_epoch, since)
                    .map_err(ledger_error)?;
            }
        }
        Ok(())
    }

    fn arm_wake(&self, child: &str, since: u64) -> Result<(), AgentChatIntentError> {
        self.conversation_links()?
            .arm_conversation_wake(child, self.host_epoch()?, since)
            .map_err(ledger_error)
    }

    fn probe(
        &self,
        conversation_ids: &[AgentChatConversationId],
        reply_bytes: usize,
    ) -> Result<Vec<ConversationWaitResult>, AgentChatIntentError> {
        conversation_ids
            .iter()
            .map(|conversation_id| {
                let settled = self
                    .conversation_links()?
                    .conversations_settled(std::slice::from_ref(conversation_id))
                    .map_err(ledger_error)?;
                let state = self.thread_state(conversation_id)?;
                let label = self.conversation_label(&state.conversation_id);
                let phase = if settled || state.is_running() {
                    state.phase
                } else {
                    Some(DurableTurnPhase::Active)
                };
                Ok(ConversationWaitResult {
                    target: ConversationWaitTarget {
                        conversation_id: state.conversation_id,
                        label,
                        phase,
                    },
                    reply: state
                        .last_assistant_text
                        .map(|text| bounded_excerpt(&text, reply_bytes)),
                })
            })
            .collect()
    }
}
