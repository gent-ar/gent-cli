//! Capability-gated attachment response writer for local IPC.

use base64::Engine;
use gent_core::MAX_ATTACHMENT_CHUNK_BYTES;
use gent_protocol::{AttachmentFrame, AttachmentReadFrame, write_json_frame};
use tokio::io::AsyncWrite;

use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    attachment_api,
    transport::{off_runtime, write_error},
};

/// Dispatches a parsed attachment frame through the daemon API and writes one typed response.
pub(crate) async fn write<S, R>(
    stream: &mut S,
    runtime: &R,
    frame: AttachmentFrame,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let reply = runtime
        .attachments()
        .ok_or_else(|| "attachments are unavailable for this runtime".to_owned())
        .and_then(|attachments| {
            attachment_api::handle(attachments, runtime.status()?.host_epoch, frame)
        });
    match reply {
        Ok(response) => write_json_frame(stream, &response).await?,
        Err(message) => {
            write_json_frame(
                stream,
                &AttachmentFrame::Error {
                    code: "invalidAttachment".into(),
                    message,
                },
            )
            .await?;
        }
    }
    Ok(true)
}

pub(crate) async fn read<S, R>(
    stream: &mut S,
    runtime: &R,
    frame: AttachmentReadFrame,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let AttachmentReadFrame::ReadAttachment {
        request_id,
        conversation_id,
        attachment_id,
    } = frame
    else {
        write_error(
            stream,
            "invalidAttachmentRead",
            "attachment read response frames are server-only",
        )
        .await?;
        return Ok(true);
    };
    let read = off_runtime(runtime, move |runtime| {
        runtime.attachments().map_or_else(
            || {
                Err(AgentChatIntentError::coded(
                    "attachmentUnavailable",
                    "attachments are unavailable for this runtime",
                ))
            },
            |attachments| attachment_api::read(attachments, &conversation_id, &attachment_id),
        )
    })
    .await?;
    let attachment = match read {
        Ok(attachment) => attachment,
        Err(rejection) => {
            rejection.write(stream).await?;
            return Ok(true);
        }
    };
    let mut offset = 0;
    for chunk in attachment
        .bytes()
        .chunks(usize::try_from(MAX_ATTACHMENT_CHUNK_BYTES)?)
    {
        let frame = AttachmentReadFrame::AttachmentChunk {
            request_id: request_id.clone(),
            offset,
            data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
        };
        write_json_frame(stream, &frame).await?;
        offset += chunk.len() as u64;
    }
    let metadata = &attachment.metadata;
    let end = AttachmentReadFrame::AttachmentRead {
        request_id,
        attachment_id: metadata.attachment_id.clone(),
        byte_len: metadata.byte_len,
        digest_sha256: metadata.digest_sha256.clone(),
    };
    write_json_frame(stream, &end).await?;
    Ok(true)
}

#[cfg(test)]
#[path = "attachment_read_tests.rs"]
mod tests;
