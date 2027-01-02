use gent_protocol::AgentChatIntentFrame;
use gent_protocol::sandbox_unavailable::SandboxUnavailable;
use gent_types::AgentChatConversationSummary;

use crate::agent_chat_intent_error::AgentChatIntentError;
use crate::workspace_git_gate::occupancy::{self, Admission};

impl super::RuntimeFacade {
    pub(super) fn require_prompt_admission(
        &self,
        conversation_id: &str,
    ) -> Result<Option<Admission>, AgentChatIntentError> {
        let Some(summary) = self.conversation_summary(conversation_id) else {
            return Ok(None);
        };
        let admission = summary.execution_path().map(occupancy::admit);
        require_workspace(&summary)?;
        let provider = summary.selection.provider;
        if let Some(host) = &self.provider_accounts {
            host.accounts().require_usable(
                provider,
                summary.account_id.as_deref(),
                summary.execution_path().map(std::path::Path::new),
            )?;
        }
        crate::permission_backend_registry::require(provider, summary.containment).map_err(
            |reason| {
                AgentChatIntentError::sandbox_unavailable(
                    SandboxUnavailable {
                        provider,
                        containment: summary.containment,
                    },
                    reason,
                )
            },
        )?;
        Ok(admission)
    }

    fn conversation_summary(&self, conversation_id: &str) -> Option<AgentChatConversationSummary> {
        let detail = self
            .agent_chat_reads
            .as_ref()?
            .detail(conversation_id)
            .ok()?;
        Some(detail.summary)
    }
}

fn require_workspace(summary: &AgentChatConversationSummary) -> Result<(), AgentChatIntentError> {
    if let Some(path) = &summary.workspace_path {
        crate::workspace_identity::require_directory(path)?;
    }
    if let Some(worktree) = &summary.worktree {
        crate::workspace_identity::require_directory(&worktree.path)
            .map_err(AgentChatIntentError::worktree_unavailable)?;
    }
    Ok(())
}

pub(crate) fn admitted_conversation(frame: &AgentChatIntentFrame) -> Option<&str> {
    match frame {
        AgentChatIntentFrame::WarmProvider(warm) => Some(&warm.conversation_id.0),
        AgentChatIntentFrame::CarryOverOpenTasks(carry) => Some(&carry.source_conversation_id.0),
        AgentChatIntentFrame::CreateLinkedConversation(create) => {
            Some(&create.parent_conversation_id.0)
        }
        AgentChatIntentFrame::SendPrompt {
            conversation_id, ..
        }
        | AgentChatIntentFrame::QueuePrompt {
            conversation_id, ..
        }
        | AgentChatIntentFrame::SendPromptWithTools {
            conversation_id, ..
        }
        | AgentChatIntentFrame::QueuePromptWithTools {
            conversation_id, ..
        }
        | AgentChatIntentFrame::SteerQueuedPrompt {
            conversation_id, ..
        }
        | AgentChatIntentFrame::SteerQueuedPromptForTurn {
            conversation_id, ..
        }
        | AgentChatIntentFrame::ContinueFromSavedHistory {
            conversation_id, ..
        }
        | AgentChatIntentFrame::SendToConversation {
            target_conversation_id: conversation_id,
            ..
        } => Some(&conversation_id.0),
        AgentChatIntentFrame::SteerPromptForTurn(steer) => Some(&steer.conversation_id.0),
        _ => None,
    }
}

pub(crate) fn prompt_intent(frame: &AgentChatIntentFrame) -> bool {
    matches!(
        frame,
        AgentChatIntentFrame::SendPrompt { .. }
            | AgentChatIntentFrame::SteerPromptForTurn(_)
            | AgentChatIntentFrame::QueuePrompt { .. }
            | AgentChatIntentFrame::SendPromptWithTools { .. }
            | AgentChatIntentFrame::QueuePromptWithTools { .. }
    )
}

pub(crate) fn prompt_admission_error(
    error: crate::ordinary_lifecycle_control::OrdinaryPromptAdmissionError,
) -> crate::agent_chat_intent_error::AgentChatIntentError {
    match error {
        crate::ordinary_lifecycle_control::OrdinaryPromptAdmissionError::RecoveryInProgress => {
            gent_types::AgentChatRejection::LifecycleRecoveryInProgress
        }
        crate::ordinary_lifecycle_control::OrdinaryPromptAdmissionError::ShuttingDown => {
            gent_types::AgentChatRejection::LifecycleShuttingDown
        }
    }
    .into()
}

#[cfg(test)]
mod tests {
    use gent_protocol::{AgentChatIntentFrame, conversation_links::LinkedConversationCreate};
    use gent_types::{AgentChatConversationId, AgentChatRequestId, ReceiptId};

    use super::{admitted_conversation, prompt_admission_error, prompt_intent};
    use crate::ordinary_lifecycle_control::OrdinaryPromptAdmissionError;

    #[test]
    fn warming_and_linked_creation_pass_the_prompt_admission_check_for_their_conversation() {
        let warm = AgentChatIntentFrame::WarmProvider(gent_protocol::AgentChatProviderWarm {
            request_id: AgentChatRequestId("warm".into()),
            conversation_id: AgentChatConversationId("warmed".into()),
            run_id: gent_types::AgentChatRunId("run".into()),
        });
        let linked = AgentChatIntentFrame::CreateLinkedConversation(LinkedConversationCreate {
            prompt: Some("start".into()),
            ..LinkedConversationCreate::new(
                AgentChatRequestId("linked".into()),
                ReceiptId("linked".into()),
                AgentChatConversationId("parent".into()),
                "child".into(),
            )
        });
        assert_eq!(admitted_conversation(&warm), Some("warmed"));
        assert_eq!(admitted_conversation(&linked), Some("parent"));
    }

    #[test]
    fn unavailable_prompt_admission_is_a_typed_retryable_rejection() {
        assert_eq!(
            prompt_admission_error(OrdinaryPromptAdmissionError::RecoveryInProgress).code,
            "lifecycleRecoveryInProgress"
        );
        assert_eq!(
            prompt_admission_error(OrdinaryPromptAdmissionError::ShuttingDown).code,
            "lifecycleShuttingDown"
        );
    }

    #[test]
    fn tool_bearing_prompts_acquire_the_same_admission_permit() {
        let send = AgentChatIntentFrame::SendPromptWithTools {
            request_id: AgentChatRequestId("request".into()),
            receipt_id: ReceiptId("receipt".into()),
            conversation_id: AgentChatConversationId("conversation".into()),
            text: "use tools".into(),
            attachment_ids: vec![],
            tool_source_ids: vec!["mcp:docs".into()],
        };
        let AgentChatIntentFrame::SendPromptWithTools {
            request_id,
            receipt_id,
            conversation_id,
            text,
            attachment_ids,
            tool_source_ids,
        } = send.clone()
        else {
            unreachable!();
        };
        let queue = AgentChatIntentFrame::QueuePromptWithTools {
            request_id,
            receipt_id,
            conversation_id,
            text,
            attachment_ids,
            tool_source_ids,
        };
        assert!(prompt_intent(&send));
        assert!(prompt_intent(&queue));
    }
}
