use gent_protocol::{
    WORKSPACE_GIT_CAPABILITY, WORKSPACE_GIT_TEXT_CAPABILITY, WorkspaceGitFrame, read_json_frame,
    write_json_frame,
};
use gent_types::{CapabilitySet, WorkspaceGitOperation};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{
    api::RuntimeApi,
    text_only_run::Requester,
    transport::{off_runtime, write_error},
};

pub(crate) struct TextWriting(WorkspaceGitFrame);

impl TextWriting {
    pub(crate) fn requested(capabilities: &CapabilitySet, raw: &Value) -> Option<Self> {
        let negotiated = |capability: &str| capabilities.0.iter().any(|item| item == capability);
        if !negotiated(WORKSPACE_GIT_CAPABILITY) || !negotiated(WORKSPACE_GIT_TEXT_CAPABILITY) {
            return None;
        }
        let frame = serde_json::from_value(raw.clone()).ok()?;
        matches!(
            frame,
            WorkspaceGitFrame::GitRequest {
                operation: WorkspaceGitOperation::WriteText { .. },
                ..
            }
        )
        .then_some(Self(frame))
    }

    pub(crate) async fn serve<S, R>(
        self,
        stream: &mut S,
        runtime: &R,
    ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
        R: RuntimeApi,
    {
        let waiting = Waiting::default();
        let requester = waiting.0.clone();
        let answer = off_runtime(runtime, move |runtime| {
            runtime.workspace_git(self.0, requester)
        });
        tokio::pin!(answer);
        let (mut reader, mut writer) = tokio::io::split(stream);
        let interruption = tokio::select! {
            reply = &mut answer => {
                match reply? {
                    Ok(reply) => write_json_frame(&mut writer, &reply).await?,
                    Err(rejection) => rejection.write(&mut writer).await?,
                }
                return Ok(true);
            }
            input = read_json_frame::<_, Value>(&mut reader) => input,
        };
        waiting.0.leave();
        let _ = answer.await;
        if interruption.is_ok() {
            write_error(
                &mut writer,
                "invalidGitTextFrame",
                "only disconnect is valid while a text is written",
            )
            .await?;
        }
        Ok(false)
    }
}

#[derive(Default)]
struct Waiting(Requester);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.leave();
    }
}

#[cfg(test)]
#[path = "git_text_transport_tests.rs"]
mod tests;
