use crate::{
    api::RuntimeApi,
    text_only_run::Requester,
    transport::{off_runtime, write_error},
};
use gent_protocol::{WORKSPACE_GIT_CAPABILITY, WorkspaceGitFrame, write_json_frame};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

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
    let negotiated = |capability: &str| capabilities.0.iter().any(|item| item == capability);
    if !negotiated(WORKSPACE_GIT_CAPABILITY) {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<WorkspaceGitFrame>(raw.clone()) else {
        return Ok(false);
    };
    if !frame.operation_capability().is_none_or(negotiated) {
        return Ok(false);
    }
    if !matches!(
        frame,
        WorkspaceGitFrame::GitRequest { .. }
            | WorkspaceGitFrame::ResolveRequest { .. }
            | WorkspaceGitFrame::ResolveIdRequest { .. }
    ) {
        write_error(
            stream,
            "invalidWorkspaceGit",
            "only gitRequest, gitFollow, resolveRequest and resolveIdRequest are client frames",
        )
        .await?;
        return Ok(true);
    }
    let requester = Requester::default();
    match off_runtime(runtime, move |runtime| {
        runtime.workspace_git(frame, requester)
    })
    .await?
    {
        Ok(reply) => write_json_frame(stream, &reply).await?,
        Err(rejection) => rejection.write(stream).await?,
    }
    Ok(true)
}

#[path = "workspace_git_follow.rs"]
pub(crate) mod follow;
