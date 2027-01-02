use gent_protocol::{AgentChatCarriedOver, AgentChatIntentFrame};
use gent_runtime::RuntimeError;
use gent_types::HostEpoch;

use super::{RuntimeFacade, prompt_admission};
use crate::agent_chat_intent_error::AgentChatIntentError;

impl RuntimeFacade {
    pub(super) fn carry_over_intent(
        &self,
        host_epoch: HostEpoch,
        frame: &AgentChatIntentFrame,
    ) -> Result<Option<AgentChatIntentFrame>, AgentChatIntentError> {
        let AgentChatIntentFrame::CarryOverOpenTasks(carry) = frame else {
            return Ok(None);
        };
        let _permit = self
            .ordinary_prompt_ingress
            .as_ref()
            .map(|ingress| ingress.acquire_prompt())
            .transpose()
            .map_err(prompt_admission::prompt_admission_error)?;
        let (receipt, conversation_id, run_id) = self
            .conversation_links()?
            .carry_over_open_tasks(&carry.receipt_id, host_epoch, &carry.source_conversation_id)
            .map_err(RuntimeError::from)?;
        self.wake_carried_prompts(&conversation_id, &run_id);
        Ok(Some(AgentChatIntentFrame::OpenTasksCarriedOver(
            AgentChatCarriedOver {
                request_id: carry.request_id.clone(),
                receipt,
                source_conversation_id: carry.source_conversation_id.clone(),
                conversation_id,
                run_id,
            },
        )))
    }
}
