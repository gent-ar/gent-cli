use async_trait::async_trait;
use gent_ports::{AgentChatReadLedger, ConversationLinkLedger, PendingPermissionLedger};
use gent_protocol::AgentChatPermissionFrame;
use gent_store::SqliteLedger;
use gent_types::PermissionDecisionResponse;

use crate::ordinary_lifecycle_cadence::OrdinaryPromptIngress;

#[path = "agent_chat_answer_attachments.rs"]
mod answer_attachments;
#[path = "agent_chat_permission_api_decision.rs"]
mod decision;
#[path = "permission_policy_grant.rs"]
pub(crate) mod grant;
#[path = "agent_chat_permission_api_receipt.rs"]
pub(crate) mod receipt;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PermissionExchangeError {
    InputInvalid(String),
    CommandPattern(gent_types::CommandPatternError),
    NotLinked,
    AttachmentUnavailable,
    AttachmentNeedsWorkspace,
    Failed(String),
}

impl From<String> for PermissionExchangeError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

#[async_trait]
pub(crate) trait AgentChatPermissionPort: Send + Sync {
    async fn exchange(
        &self,
        frame: AgentChatPermissionFrame,
    ) -> Result<AgentChatPermissionFrame, PermissionExchangeError>;

    fn lookup_receipt(
        &self,
        _receipt_id: &gent_types::ReceiptId,
    ) -> Result<gent_types::ReceiptLookup, String> {
        Err("receipt lookup is unavailable".into())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StandaloneAgentChatPermissionPort {
    ledger: SqliteLedger,
    ingress: OrdinaryPromptIngress<SqliteLedger>,
    attachments: std::path::PathBuf,
}

impl StandaloneAgentChatPermissionPort {
    #[must_use]
    pub(crate) fn new(
        ledger: SqliteLedger,
        ingress: OrdinaryPromptIngress<SqliteLedger>,
        attachments: std::path::PathBuf,
    ) -> Self {
        Self {
            ledger,
            ingress,
            attachments,
        }
    }
}

#[async_trait]
impl AgentChatPermissionPort for StandaloneAgentChatPermissionPort {
    fn lookup_receipt(
        &self,
        receipt_id: &gent_types::ReceiptId,
    ) -> Result<gent_types::ReceiptLookup, String> {
        self.ledger
            .lookup_receipt(receipt_id)
            .map_err(|error| error.to_string())
    }

    async fn exchange(
        &self,
        frame: AgentChatPermissionFrame,
    ) -> Result<AgentChatPermissionFrame, PermissionExchangeError> {
        match frame {
            AgentChatPermissionFrame::RespondLinked {
                request_id,
                receipt_id,
                parent_conversation_id,
                response,
            } => {
                self.require_linked(&parent_conversation_id, &response)?;
                self.exchange(AgentChatPermissionFrame::Respond {
                    request_id,
                    receipt_id,
                    response,
                })
                .await
            }
            AgentChatPermissionFrame::PendingRead {
                request_id,
                conversation_id,
            } => {
                let request = self
                    .ledger
                    .conversation_pending_permission(&conversation_id)
                    .map_err(|error| error.to_string())?;
                Ok(AgentChatPermissionFrame::Pending {
                    request_id,
                    request,
                })
            }
            AgentChatPermissionFrame::Respond {
                request_id,
                receipt_id,
                response,
            } => {
                validate_response_input(response.input.as_ref())?;
                if response.binding.conversation_id.0.is_empty()
                    || response.binding.run_id.0.is_empty()
                {
                    return Err(String::from("permission response binding is invalid").into());
                }
                self.validate_command_pattern(&response)?;
                let provider = self.provider_for(&response)?;
                if provider == gent_types::AgentChatProvider::Claurst
                    && (response.input.is_some() || !response.answer_attachments.is_empty())
                {
                    return Err(String::from("Claurst cannot receive an edited permission response or question answer through its current ACP permission channel").into());
                }
                let receipt = match provider {
                    gent_types::AgentChatProvider::Claurst => {
                        self.ingress
                            .respond_claurst_permission_with_receipt(response.clone(), receipt_id)
                            .await?
                    }
                    gent_types::AgentChatProvider::Codex => {
                        self.respond_codex_with_receipt(&response, &receipt_id)?
                    }
                    gent_types::AgentChatProvider::Claude => {
                        self.respond_claude_with_receipt(&response, &receipt_id)?
                    }
                };
                Ok(AgentChatPermissionFrame::Accepted {
                    request_id,
                    receipt,
                    decision_id: response.binding.decision_id.0,
                })
            }
            AgentChatPermissionFrame::Pending { .. }
            | AgentChatPermissionFrame::Accepted { .. } => {
                Err(String::from("permission response frames are server-only").into())
            }
        }
    }
}

fn validate_response_input(input: Option<&serde_json::Value>) -> Result<(), String> {
    let Some(input) = input else {
        return Ok(());
    };
    if !input.is_object() {
        return Err("permission response input must be an object".into());
    }
    let bytes = serde_json::to_vec(input).map_err(|error| error.to_string())?;
    if bytes.len() > 16 * 1024 {
        return Err("permission response input exceeds the bounded limit".into());
    }
    Ok(())
}

impl StandaloneAgentChatPermissionPort {
    fn require_linked(
        &self,
        parent: &gent_types::AgentChatConversationId,
        response: &PermissionDecisionResponse,
    ) -> Result<(), PermissionExchangeError> {
        self.ledger
            .read_conversation_parent(&response.binding.conversation_id.0)
            .map_err(|error| error.to_string())?
            .filter(|link| link.parent_conversation_id == parent.0)
            .map(|_| ())
            .ok_or(PermissionExchangeError::NotLinked)
    }

    fn validate_command_pattern(
        &self,
        response: &PermissionDecisionResponse,
    ) -> Result<(), PermissionExchangeError> {
        let pattern_answer =
            response.response == gent_types::PermissionDecisionResponseKind::ApproveCommandPattern;
        match (pattern_answer, response.command_pattern.is_some()) {
            (true, false) => {
                return Err(PermissionExchangeError::CommandPattern(
                    gent_types::CommandPatternError::Missing,
                ));
            }
            (false, true) => {
                return Err(PermissionExchangeError::CommandPattern(
                    gent_types::CommandPatternError::Unexpected,
                ));
            }
            (false, false) => return Ok(()),
            (true, true) => {}
        }
        let pending = self
            .ledger
            .pending_permission(&response.binding.conversation_id, &response.binding.run_id)
            .map_err(|error| error.to_string())?
            .filter(|pending| pending.binding == response.binding);
        match pending {
            Some(pending) => gent_types::answered_command_grant(&pending.request, response)
                .map(|_| ())
                .map_err(PermissionExchangeError::CommandPattern),
            None => Ok(()),
        }
    }

    fn provider_for(
        &self,
        response: &PermissionDecisionResponse,
    ) -> Result<gent_types::AgentChatProvider, String> {
        let detail = self
            .ledger
            .read_agent_chat_detail(&response.binding.conversation_id.0)
            .map_err(|error| error.to_string())?;
        detail
            .runs
            .into_iter()
            .find(|run| run.run_id == response.binding.run_id.0)
            .map(|run| run.selection.provider)
            .ok_or_else(|| "permission response run is unavailable".into())
    }
}

#[cfg(test)]
#[path = "agent_chat_permission_api_tests.rs"]
mod tests;
