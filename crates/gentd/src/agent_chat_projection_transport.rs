use std::io;

use gent_protocol::{
    AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY, AGENT_CHAT_PROJECTION_CAPABILITY,
    AGENT_CHAT_PROJECTION_WINDOW_CAPABILITY, AgentChatProjectionDelta, AgentChatProjectionFrame,
    ProjectionCursor, encode_json_frame, read_json_frame, write_json_frame,
};
use gent_store::LedgerWake;
use gent_types::{CapabilitySet, HostEpoch};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

#[path = "agent_chat_projection_bounded.rs"]
pub(crate) mod bounded;
use bounded::BoundedOutput;
#[path = "agent_chat_summary_follow.rs"]
mod follow;
pub(crate) use follow::Follow;

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

pub(crate) async fn serve<S, R>(
    stream: S,
    runtime: R,
    request_id: String,
    conversation_id: String,
    after_cursor: ProjectionCursor,
    bounded_through: Option<ProjectionCursor>,
    owner_epoch: Option<HostEpoch>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    R: ProjectionFollowPort,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let owner = match runtime.host_epoch() {
        Ok(current) => owner_epoch.unwrap_or(current),
        Err(message) => return write_error(&mut writer, "projectionFollowFailed", &message).await,
    };
    let mut bounded =
        bounded_through.map(|through| BoundedOutput::new(after_cursor.value, through.value));
    let mut commits = runtime.wakes(&conversation_id);
    let mut catalogs = runtime.command_catalogs();
    catalogs.borrow_and_update();
    let mut cursor = after_cursor;
    loop {
        commits.borrow_and_update();
        if runtime.host_epoch().ok() != Some(owner) {
            return write_error(
                &mut writer,
                "projectionOwnerRestarted",
                "the Gentd that owned this conversation restarted; restore from pages",
            )
            .await;
        }
        let (conversation, after, state) =
            (conversation_id.clone(), cursor.clone(), bounded.take());
        let before = cursor.value;
        let deltas = match off_runtime(&runtime, move |runtime| {
            let mut state = state;
            let deltas = runtime.projection_deltas(&conversation, &after, state.as_mut());
            (deltas, state)
        })
        .await
        {
            Ok((Ok(deltas), state)) => {
                bounded = state;
                deltas
            }
            Ok((Err(message), _)) => {
                return write_error(&mut writer, "projectionFollowFailed", &message).await;
            }
            Err(error) => {
                return write_error(&mut writer, "projectionFollowFailed", &error.to_string())
                    .await;
            }
        };
        let seen = bounded.as_ref().and_then(BoundedOutput::seen);
        let delivered = !deltas.is_empty() || seen.is_some_and(|seen| seen > before);
        let mut page = Vec::new();
        for delta in deltas {
            let next = delta_cursor(&delta);
            encode_json_frame(
                &mut page,
                &AgentChatProjectionFrame::Delta {
                    request_id: request_id.clone(),
                    delta,
                },
            )?;
            cursor = next;
        }
        if !page.is_empty() {
            writer.write_all(&page).await?;
            writer.flush().await?;
        }
        if let Some(seen) = seen.filter(|seen| *seen > cursor.value) {
            cursor = ProjectionCursor { value: seen };
        }
        if delivered {
            continue;
        }
        tokio::select! {
            input = read_json_frame::<_, Value>(&mut reader) => match input {
                Ok(_) => return write_error(&mut writer, "invalidProjectionFollowFrame", "only disconnect is valid after projection follow").await,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(error) => return Err(Box::new(error)),
            },
            changed = commits.changed() => if changed.is_err() {
                return write_error(&mut writer, "projectionFollowFailed", "the ledger is closed").await;
            },
            Ok(()) = catalogs.changed() => {
                write_json_frame(
                    &mut writer,
                    &AgentChatProjectionFrame::Delta {
                        request_id: request_id.clone(),
                        delta: commands_listed(&cursor),
                    },
                )
                .await?;
            },
        }
    }
}

pub(crate) trait ProjectionFollowPort: Clone + Send + Sync + 'static {
    fn wakes(&self, conversation_id: &str) -> tokio::sync::watch::Receiver<u64>;
    fn host_epoch(&self) -> Result<HostEpoch, String>;
    fn command_catalogs(&self) -> tokio::sync::watch::Receiver<u64> {
        crate::runtime_facade::model_catalog::command_changes::subscribe()
    }
    fn projection_deltas(
        &self,
        conversation_id: &str,
        after_cursor: &ProjectionCursor,
        bounded: Option<&mut BoundedOutput>,
    ) -> Result<Vec<AgentChatProjectionDelta>, String>;
}

impl<R: RuntimeApi> ProjectionFollowPort for R {
    fn wakes(&self, conversation_id: &str) -> tokio::sync::watch::Receiver<u64> {
        self.ledger_wakes(LedgerWake::Conversation(conversation_id))
    }

    fn host_epoch(&self) -> Result<HostEpoch, String> {
        self.status().map(|status| status.host_epoch)
    }

    fn projection_deltas(
        &self,
        conversation_id: &str,
        after_cursor: &ProjectionCursor,
        bounded: Option<&mut BoundedOutput>,
    ) -> Result<Vec<AgentChatProjectionDelta>, String> {
        self.agent_chat_projection_follow(conversation_id, after_cursor, bounded)
    }
}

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
    if !capabilities
        .0
        .iter()
        .any(|item| item == AGENT_CHAT_PROJECTION_CAPABILITY)
    {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<AgentChatProjectionFrame>(raw.clone()) else {
        return Ok(false);
    };
    let window = matches!(
        frame,
        AgentChatProjectionFrame::ConversationTurnCursorsRequest { .. }
            | AgentChatProjectionFrame::ConversationWindowRequest { .. }
    );
    let negotiated = |capability: &str| capabilities.0.iter().any(|item| item == capability);
    let output = matches!(frame, AgentChatProjectionFrame::ToolOutputRequest { .. });
    if !(window && negotiated(AGENT_CHAT_PROJECTION_WINDOW_CAPABILITY)
        || output && negotiated(AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY)
        || matches!(
            frame,
            AgentChatProjectionFrame::ConversationSnapshotRequest { .. }
        ))
    {
        return Ok(false);
    }
    match off_runtime(runtime, move |runtime| runtime.agent_chat_projection(frame)).await? {
        Ok(
            reply @ (AgentChatProjectionFrame::ConversationSnapshot { .. }
            | AgentChatProjectionFrame::ConversationTurnCursors { .. }
            | AgentChatProjectionFrame::ConversationWindow { .. }
            | AgentChatProjectionFrame::ToolOutputPage { .. }),
        ) => {
            write_json_frame(stream, &reply).await?;
        }
        Ok(_) => {
            write_error(
                stream,
                "invalidAgentChatProjection",
                "agent-chat runtime returned an invalid projection frame",
            )
            .await?
        }
        Err(rejection) => write_error(stream, rejection.code, &rejection.message).await?,
    }
    Ok(true)
}

fn commands_listed(cursor: &ProjectionCursor) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Catalog {
        cursor: cursor.clone(),
        catalog: gent_protocol::ProjectionCatalog {
            catalog_id: gent_protocol::COMMAND_CATALOG_ID.into(),
            selected_id: None,
            records: Vec::new(),
        },
    }
}

fn delta_cursor(delta: &AgentChatProjectionDelta) -> ProjectionCursor {
    ProjectionCursor {
        value: bounded::cursor(delta),
    }
}

#[cfg(test)]
#[path = "agent_chat_projection_transport_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "agent_chat_projection_owner_tests.rs"]
mod owner_tests;
