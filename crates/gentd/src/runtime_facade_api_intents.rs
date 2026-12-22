use gent_ports::AgentChatPromptDispatchLedger;
use gent_protocol::{AgentChatIntentFrame, conversation_links::is_conversation_link_frame};
use gent_types::HostEpoch;

use super::{RuntimeFacade, prompt_admission};
use crate::{
    agent_chat_api::{self, IntentContext, PromptCommitWake},
    agent_chat_checkpoint_api::capture::PromptSnapshots,
    agent_chat_intent_error::AgentChatIntentError,
};

#[path = "runtime_facade_interrupt.rs"]
mod interrupt;
#[path = "runtime_facade_provider_warm.rs"]
mod provider_warm;

impl RuntimeFacade {
    pub(super) fn exchange_agent_chat_intent(
        &self,
        frame: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let _admission = prompt_admission::admitted_conversation(&frame)
            .map(|conversation_id| self.require_prompt_admission(conversation_id))
            .transpose()?
            .flatten()
            .filter(|_| !is_conversation_link_frame(&frame));
        if let Some(reply) = self.provider_warm_intent(&frame)? {
            return Ok(vec![reply]);
        }
        if let Some(replies) = self.conversation_link_intent(&frame)? {
            return Ok(replies);
        }
        let host_epoch = self.host_epoch()?;
        if let Some(reply) = self.user_command_intent(host_epoch, &frame)? {
            return Ok(vec![reply]);
        }
        if let Some(reply) = self.targeted_steer_intent(host_epoch, &frame)? {
            return Ok(vec![reply]);
        }
        let frame = self.with_default_selection(frame)?;
        let frame = self.fit_catalog_selection(frame)?;
        let switched = super::model_catalog::switched_selection(&frame);
        if let Some(reply) = self.interrupt_intent(host_epoch, frame.clone())? {
            return Ok(vec![reply]);
        }
        if let Some(reply) = self.queued_prompt_intent(host_epoch, frame.clone())? {
            return Ok(vec![reply]);
        }
        if let Some(replies) = self.session_continuation_intent(&frame)? {
            return Ok(replies);
        }
        if let AgentChatIntentFrame::ImportTranscript {
            request_id,
            conversation_id,
            run_id,
            entries,
        } = frame
        {
            return Ok(vec![self.import_transcript(
                request_id,
                conversation_id,
                run_id,
                &entries,
            )?]);
        }
        let snapshots = if prompt_admission::prompt_intent(&frame)
            && let Some(conversation_id) = prompt_admission::admitted_conversation(&frame)
        {
            PromptSnapshots::prepare(&self.transcript_import_ledger, conversation_id)
                .map_err(gent_runtime::RuntimeError::Ledger)?
        } else {
            PromptSnapshots::default()
        };
        let context = IntentContext {
            host_epoch,
            workspace_baseline: snapshots.baseline.as_deref(),
        };
        let replies = if let Some(ingress) = &self.ordinary_prompt_ingress {
            let _permit = prompt_admission::prompt_intent(&frame)
                .then(|| ingress.acquire_prompt())
                .transpose()
                .map_err(prompt_admission::prompt_admission_error)?;
            let mut ingress = ingress.clone();
            agent_chat_api::exchange_with_wake(
                &self.agent_chat_conversations,
                &self.agent_chat_prompts,
                &self.agent_chat_switches,
                &self.agent_chat_forks,
                context,
                frame,
                &mut ingress,
            )
        } else {
            agent_chat_api::exchange(
                &self.agent_chat_conversations,
                &self.agent_chat_prompts,
                &self.agent_chat_switches,
                &self.agent_chat_forks,
                context,
                frame,
            )
        }?;
        self.remember_switched_selection(switched, &replies);
        for reply in &replies {
            if let AgentChatIntentFrame::Accepted {
                conversation_id,
                run_id,
                turn_id,
                ..
            } = reply
            {
                snapshots.record_turn_start(
                    &self.transcript_import_ledger,
                    host_epoch,
                    conversation_id,
                    run_id,
                    turn_id,
                );
            }
        }
        for reply in &replies {
            if let AgentChatIntentFrame::Switched {
                conversation_id,
                run_id,
                ..
            } = reply
            {
                self.reap_superseded_warm_processes();
                self.wake_carried_prompts(conversation_id, run_id);
            }
        }
        Ok(replies)
    }

    fn wake_carried_prompts(
        &self,
        conversation_id: &gent_types::AgentChatConversationId,
        run_id: &gent_types::AgentChatRunId,
    ) {
        let Some(ingress) = &self.ordinary_prompt_ingress else {
            return;
        };
        let carried = match self
            .transcript_import_ledger
            .read_awaiting_agent_chat_prompts(Some(&run_id.0), "", 128)
        {
            Ok(carried) => carried,
            Err(error) => {
                eprintln!(
                    "prompts carried to run {} were not woken: {error}",
                    run_id.0
                );
                return;
            }
        };
        for saved in carried {
            let mut ingress = ingress.clone();
            if let Err(error) = ingress.wake_after_prompt_commit(agent_chat_api::PromptWake {
                conversation_id: conversation_id.clone(),
                run_id: run_id.clone(),
                receipt_id: saved.receipt.receipt_id,
                disposition: saved.disposition,
            }) {
                eprintln!("prompt carried to run {} was not woken: {error}", run_id.0);
            }
        }
    }

    fn queued_prompt_intent(
        &self,
        host_epoch: HostEpoch,
        frame: AgentChatIntentFrame,
    ) -> Result<Option<AgentChatIntentFrame>, AgentChatIntentError> {
        match frame {
            AgentChatIntentFrame::CancelQueuedPrompt {
                request_id,
                receipt_id,
                conversation_id,
                message_id,
            } => {
                let receipt = self
                    .agent_chat_prompts
                    .cancel_queued(&receipt_id, host_epoch, &conversation_id, &message_id)?
                    .ok_or("agent-chat authority is disabled")?;
                Ok(Some(AgentChatIntentFrame::QueuedPromptCanceled {
                    request_id,
                    receipt,
                    conversation_id,
                    message_id,
                }))
            }
            AgentChatIntentFrame::ArchiveConversation {
                request_id,
                receipt_id,
                conversation_id,
            } => {
                let receipt = self
                    .agent_chat_prompts
                    .archive(&receipt_id, host_epoch, &conversation_id)?
                    .ok_or("agent-chat authority is disabled")?;
                crate::agent_chat_checkpoint_api::capture::discard_all(
                    &self.transcript_import_ledger,
                    &conversation_id.0,
                );
                Ok(Some(AgentChatIntentFrame::ConversationArchived {
                    request_id,
                    receipt,
                    conversation_id,
                }))
            }
            AgentChatIntentFrame::RenameConversation(rename) => {
                let (receipt, title) = self
                    .agent_chat_prompts
                    .rename(
                        &rename.receipt_id,
                        host_epoch,
                        &rename.conversation_id,
                        rename.title.as_deref(),
                    )?
                    .ok_or("agent-chat authority is disabled")?;
                Ok(Some(AgentChatIntentFrame::ConversationRenamed(
                    gent_protocol::AgentChatRenamed {
                        request_id: rename.request_id,
                        receipt,
                        conversation_id: rename.conversation_id,
                        title,
                    },
                )))
            }
            AgentChatIntentFrame::SteerQueuedPrompt {
                request_id,
                receipt_id,
                conversation_id,
                message_id,
            } => {
                let ingress = self
                    .ordinary_prompt_ingress
                    .as_ref()
                    .ok_or("agent-chat provider lifecycle is not configured")?;
                let (receipt, run_id, turn_id) = self
                    .agent_chat_prompts
                    .steer_queued(&receipt_id, host_epoch, &conversation_id, &message_id)?
                    .ok_or("agent-chat authority is disabled")?;
                let provider = self
                    .agent_chat_reads
                    .as_ref()
                    .ok_or("agent-chat reads are unavailable")?
                    .run_selection(&conversation_id.0, &run_id.0)?
                    .provider;
                ingress.steer_run(
                    provider,
                    crate::agent_chat_api::PromptWake {
                        conversation_id: conversation_id.clone(),
                        run_id,
                        receipt_id: receipt.receipt_id.clone(),
                        disposition: gent_types::AgentChatPromptDisposition::Queue,
                    },
                    turn_id.as_deref(),
                )?;
                Ok(Some(AgentChatIntentFrame::QueuedPromptSteered {
                    request_id,
                    receipt,
                    conversation_id,
                    message_id,
                }))
            }
            _ => Ok(None),
        }
    }
}
