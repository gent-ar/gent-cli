use std::io;

use gent_protocol::{
    AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY, AGENT_CHAT_PROJECTION_CAPABILITY,
    AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY, AgentChatProjectionFrame, ProjectionCursor,
    encode_json_frame, read_json_frame,
};
use gent_store::LedgerWake;
use gent_types::{CapabilitySet, HostEpoch};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

pub(crate) enum Follow {
    Conversation {
        request_id: String,
        conversation_id: String,
        after_cursor: ProjectionCursor,
        bounded_through: Option<ProjectionCursor>,
        owner_epoch: Option<HostEpoch>,
    },
    Summaries {
        request_id: String,
        after_cursor: ProjectionCursor,
    },
}

impl Follow {
    pub(crate) fn requested(capabilities: &CapabilitySet, raw: &Value) -> Option<Self> {
        let negotiated = |capability: &str| capabilities.0.iter().any(|item| item == capability);
        match serde_json::from_value(raw.clone()).ok()? {
            AgentChatProjectionFrame::FollowConversation {
                request_id,
                conversation_id,
                after_cursor,
                bounded_through,
                owner_epoch,
            } if negotiated(AGENT_CHAT_PROJECTION_CAPABILITY) => Some(Self::Conversation {
                bounded_through: negotiated(AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY)
                    .then(|| bounded_through.unwrap_or_else(|| after_cursor.clone())),
                request_id,
                conversation_id,
                after_cursor,
                owner_epoch,
            }),
            AgentChatProjectionFrame::FollowSummaries {
                request_id,
                after_cursor,
            } if negotiated(AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY) => Some(Self::Summaries {
                request_id,
                after_cursor,
            }),
            _ => None,
        }
    }

    pub(crate) async fn serve<S, R>(
        self,
        stream: S,
        runtime: R,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
        R: RuntimeApi,
    {
        match self {
            Self::Conversation {
                request_id,
                conversation_id,
                after_cursor,
                bounded_through,
                owner_epoch,
            } => {
                super::serve(
                    stream,
                    runtime,
                    request_id,
                    conversation_id,
                    after_cursor,
                    bounded_through,
                    owner_epoch,
                )
                .await
            }
            Self::Summaries {
                request_id,
                after_cursor,
            } => serve_summaries(stream, runtime, request_id, after_cursor).await,
        }
    }
}

async fn serve_summaries<S, R>(
    stream: S,
    runtime: R,
    request_id: String,
    after_cursor: ProjectionCursor,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut commits = runtime.ledger_wakes(LedgerWake::Summaries);
    let mut cursor = after_cursor.value;
    loop {
        commits.borrow_and_update();
        let after = cursor;
        let changes = match off_runtime(&runtime, move |runtime| {
            runtime.agent_chat_summary_changes(after)
        })
        .await
        {
            Ok(Ok(changes)) => changes,
            Ok(Err(message)) => {
                return write_error(&mut writer, "summaryFollowFailed", &message).await;
            }
            Err(error) => {
                return write_error(&mut writer, "summaryFollowFailed", &error.to_string()).await;
            }
        };
        cursor = changes.through_cursor;
        let mut page = Vec::new();
        for delta in changes.deltas {
            encode_json_frame(
                &mut page,
                &AgentChatProjectionFrame::Delta {
                    request_id: request_id.clone(),
                    delta,
                },
            )?;
        }
        if !page.is_empty() {
            writer.write_all(&page).await?;
            writer.flush().await?;
        }
        if changes.more {
            continue;
        }
        tokio::select! {
            input = read_json_frame::<_, Value>(&mut reader) => match input {
                Ok(_) => return write_error(&mut writer, "invalidProjectionFollowFrame", "only disconnect is valid after summary follow").await,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(error) => return Err(Box::new(error)),
            },
            committed = commits.changed() => if committed.is_err() {
                return write_error(&mut writer, "summaryFollowFailed", "the ledger is closed").await;
            },
        }
    }
}
