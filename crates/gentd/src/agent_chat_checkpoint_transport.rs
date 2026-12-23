use gent_protocol::{AgentChatCheckpointFrame, write_json_frame};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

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
    let Ok(frame) = serde_json::from_value::<AgentChatCheckpointFrame>(raw.clone()) else {
        return Ok(false);
    };
    if !capabilities
        .0
        .iter()
        .any(|capability| capability == frame.capability())
    {
        return Ok(false);
    }
    if !matches!(
        frame,
        AgentChatCheckpointFrame::ListCheckpoints { .. }
            | AgentChatCheckpointFrame::RestoreCheckpoint { .. }
            | AgentChatCheckpointFrame::ReadTurnDiff { .. }
    ) {
        write_error(
            stream,
            "invalidAgentChatCheckpoint",
            "checkpoint response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    match off_runtime(runtime, move |runtime| runtime.agent_chat_checkpoint(frame)).await? {
        Ok(response) => write_json_frame(stream, &response).await?,
        Err(error) => error.write(stream).await?,
    }
    Ok(true)
}

#[cfg(test)]
#[path = "agent_chat_checkpoint_transport_tests.rs"]
mod tests;
