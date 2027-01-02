//! Capability-gated IPC for durable, provider-neutral `/goal` operations.

use gent_protocol::{GOAL_CAPABILITY, GoalFrame, reads_only_released_values, write_json_frame};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

/// Dispatches one goal request after an authority-gated capability negotiation.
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
    if !capabilities.0.iter().any(|item| item == GOAL_CAPABILITY) {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<GoalFrame>(raw.clone()) else {
        return Ok(false);
    };
    if frame.validate().is_err() || !frame.is_client_request() {
        write_error(stream, "invalidGoal", "goal request is invalid").await?;
        return Ok(true);
    }
    let mut reply = off_runtime(runtime, move |runtime| runtime.goal(frame)).await?;
    if let GoalFrame::Goal {
        goal: Some(goal), ..
    } = &mut reply
        && reads_only_released_values(capabilities)
        && let Some(released) = goal.released()
    {
        *goal = released;
    }
    write_json_frame(stream, &reply).await?;
    Ok(true)
}

#[cfg(test)]
#[path = "goal_transport_tests.rs"]
mod tests;
