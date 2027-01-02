//! Capability-gated transport for public agent-chat metadata and transcript reads.

use gent_protocol::{
    AGENT_CHAT_CONVERSATIONS_CAPABILITY, AGENT_CHAT_TRANSCRIPT_CAPABILITY,
    AgentChatConversationFrame, AgentChatTranscriptFrame, reads_only_released_values,
    write_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

/// Dispatches one read-only agent-chat frame after capability negotiation.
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
    if supports(capabilities, AGENT_CHAT_CONVERSATIONS_CAPABILITY) {
        if let Ok(frame) = serde_json::from_value::<AgentChatConversationFrame>(raw.clone()) {
            return conversation(stream, runtime, capabilities, frame).await;
        }
    }
    if supports(capabilities, AGENT_CHAT_TRANSCRIPT_CAPABILITY) {
        if let Ok(frame) = serde_json::from_value::<AgentChatTranscriptFrame>(raw.clone()) {
            return transcript(stream, runtime, frame).await;
        }
    }
    Ok(false)
}

async fn conversation<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    frame: AgentChatConversationFrame,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    if !matches!(
        frame,
        AgentChatConversationFrame::SummaryRequest { .. }
            | AgentChatConversationFrame::DetailRequest { .. }
    ) {
        write_error(
            stream,
            "invalidAgentChatRead",
            "agent-chat conversation response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    match off_runtime(runtime, move |runtime| {
        runtime.agent_chat_conversation(frame)
    })
    .await?
    {
        Ok(
            mut reply @ (AgentChatConversationFrame::Summary(_)
            | AgentChatConversationFrame::Detail(_)),
        ) => {
            if reads_only_released_values(capabilities) {
                keep_released(&mut reply);
            }
            write_json_frame(stream, &reply).await?;
        }
        Ok(_) => {
            write_error(
                stream,
                "invalidAgentChatRead",
                "agent-chat runtime returned a request frame",
            )
            .await?;
        }
        Err(rejection) => write_error(stream, rejection.code, &rejection.message).await?,
    }
    Ok(true)
}

async fn transcript<S, R>(
    stream: &mut S,
    runtime: &R,
    frame: AgentChatTranscriptFrame,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    if !matches!(frame, AgentChatTranscriptFrame::PageRequest { .. }) {
        write_error(
            stream,
            "invalidAgentChatRead",
            "agent-chat transcript response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    match off_runtime(runtime, move |runtime| runtime.agent_chat_transcript(frame)).await? {
        Ok(AgentChatTranscriptFrame::Page(page)) => {
            write_json_frame(stream, &AgentChatTranscriptFrame::Page(page)).await?;
        }
        Ok(_) => {
            write_error(
                stream,
                "invalidAgentChatRead",
                "agent-chat runtime returned a request frame",
            )
            .await?;
        }
        Err(rejection) => write_error(stream, rejection.code, &rejection.message).await?,
    }
    Ok(true)
}

fn keep_released(reply: &mut AgentChatConversationFrame) {
    match reply {
        AgentChatConversationFrame::Summary(summary) => summary.keep_released(),
        AgentChatConversationFrame::Detail(detail) => detail.summary.keep_released(),
        _ => {}
    }
}

fn supports(capabilities: &CapabilitySet, capability: &str) -> bool {
    capabilities.0.iter().any(|item| item == capability)
}

#[cfg(test)]
#[path = "agent_chat_read_transport_tests.rs"]
mod tests;
