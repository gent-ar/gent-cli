use gent_protocol::{
    AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY, AGENT_CHAT_PERMISSIONS_CAPABILITY,
    AgentChatPermissionFrame, write_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    agent_chat_permission_api::PermissionExchangeError, api::RuntimeApi, transport::write_error,
};

pub(crate) const PERMISSION_EXPIRED: &str = "agentChatPermissionExpired";
pub(crate) const PERMISSION_NOT_LINKED: &str = "agentChatPermissionNotLinked";
pub(crate) const ANSWER_ATTACHMENT_UNAVAILABLE: &str = "answerAttachmentUnavailable";
pub(crate) const ANSWER_ATTACHMENT_NEEDS_WORKSPACE: &str = "answerAttachmentNeedsWorkspace";
pub(crate) const PERMISSION_INPUT_INVALID: &str = "agentChatPermissionInputInvalid";

pub(crate) async fn dispatch<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let negotiated = |wanted: &str| capabilities.0.iter().any(|capability| capability == wanted);
    if !negotiated(AGENT_CHAT_PERMISSIONS_CAPABILITY) {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<AgentChatPermissionFrame>(raw.clone()) else {
        return Ok(false);
    };
    if matches!(
        frame,
        AgentChatPermissionFrame::Pending { .. } | AgentChatPermissionFrame::Accepted { .. }
    ) {
        write_error(
            stream,
            "invalidAgentChatPermission",
            "permission response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    if attaches_files(&frame) && !negotiated(AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY) {
        return Ok(false);
    }
    let Some(port) = runtime.agent_chat_permission_port() else {
        write_error(
            stream,
            "agentChatPermissionUnavailable",
            "permission authority is unavailable",
        )
        .await?;
        return Ok(true);
    };
    dispatch_port(stream, port.as_ref(), raw).await
}

fn attaches_files(frame: &AgentChatPermissionFrame) -> bool {
    match frame {
        AgentChatPermissionFrame::Respond { response, .. }
        | AgentChatPermissionFrame::RespondLinked { response, .. } => {
            !response.answer_attachments.is_empty()
        }
        _ => false,
    }
}

pub(crate) async fn dispatch_port<S, P>(
    stream: &mut S,
    port: &P,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    P: crate::agent_chat_permission_api::AgentChatPermissionPort + ?Sized,
{
    let Ok(frame) = serde_json::from_value::<AgentChatPermissionFrame>(raw.clone()) else {
        return Ok(false);
    };
    if matches!(
        frame,
        AgentChatPermissionFrame::Pending { .. } | AgentChatPermissionFrame::Accepted { .. }
    ) {
        write_error(
            stream,
            "invalidAgentChatPermission",
            "permission response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    match port.exchange(frame).await {
        Ok(AgentChatPermissionFrame::Accepted { receipt, .. })
            if receipt.status == gent_types::ReceiptStatus::Rejected =>
        {
            write_error(
                stream,
                PERMISSION_EXPIRED,
                "the provider run that asked for this decision has ended",
            )
            .await?;
        }
        Ok(response) => write_json_frame(stream, &response).await?,
        Err(PermissionExchangeError::InputInvalid(message)) => {
            write_error(stream, PERMISSION_INPUT_INVALID, &message).await?;
        }
        Err(PermissionExchangeError::CommandPattern(error)) => {
            write_error(stream, error.code(), &error.to_string()).await?;
        }
        Err(PermissionExchangeError::NotLinked) => {
            write_error(
                stream,
                PERMISSION_NOT_LINKED,
                "the conversation that asked is not a child of the named conversation",
            )
            .await?;
        }
        Err(PermissionExchangeError::AttachmentUnavailable) => {
            write_error(
                stream,
                ANSWER_ATTACHMENT_UNAVAILABLE,
                "an attached file is no longer available; the request is still pending",
            )
            .await?;
        }
        Err(PermissionExchangeError::AttachmentNeedsWorkspace) => {
            write_error(
                stream,
                ANSWER_ATTACHMENT_NEEDS_WORKSPACE,
                "the chat has no folder that can hold the attached files; the request is still pending",
            )
            .await?;
        }
        Err(PermissionExchangeError::Failed(message)) => {
            write_error(stream, "agentChatPermissionRejected", &message).await?;
        }
    }
    Ok(true)
}

#[cfg(test)]
#[path = "agent_chat_permission_transport_tests.rs"]
mod tests;
