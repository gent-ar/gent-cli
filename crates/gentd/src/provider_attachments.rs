use std::path::{Path, PathBuf};

use gent_ports::{AttachmentBlobStore, AttachmentLedger};
use gent_types::AttachmentMetadata;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::agent_chat_intent_error::AgentChatIntentError;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedTurnAttachment {
    pub(crate) metadata: AttachmentMetadata,
    bytes: Vec<u8>,
}

impl ResolvedTurnAttachment {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub(crate) fn resolve<L, B>(
    ledger: &L,
    blobs: &B,
    turn_id: &str,
) -> Result<Vec<ResolvedTurnAttachment>, String>
where
    L: AttachmentLedger,
    B: AttachmentBlobStore,
{
    ledger
        .turn_attachments(turn_id)
        .map_err(|_| "turn attachments are unavailable".to_owned())?
        .into_iter()
        .map(|metadata| read_verified(blobs, metadata).map_err(|error| error.message))
        .collect()
}

pub(crate) fn read_verified<B: AttachmentBlobStore>(
    blobs: &B,
    metadata: AttachmentMetadata,
) -> Result<ResolvedTurnAttachment, AgentChatIntentError> {
    let bytes = blobs
        .read_attachment_blob(&metadata.storage_key)
        .map_err(|_| {
            AgentChatIntentError::coded(
                "attachmentUnavailable",
                "attachment content is unavailable",
            )
        })?;
    (bytes.len() as u64 == metadata.byte_len
        && hex::encode(Sha256::digest(&bytes)) == metadata.digest_sha256)
        .then_some(ResolvedTurnAttachment { metadata, bytes })
        .ok_or_else(|| {
            AgentChatIntentError::coded(
                "attachmentUnverified",
                "attachment content verification failed",
            )
        })
}

pub(crate) fn claude_content(attachments: &[ResolvedTurnAttachment]) -> Vec<Value> {
    attachments
        .iter()
        .filter(|attachment| image(&attachment.metadata.media_type))
        .map(|attachment| {
            json!({"type":"image","source":{"type":"base64","media_type":attachment.metadata.media_type,"data":base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &attachment.bytes)}})
        })
        .collect()
}

pub(crate) const PUBLIC_INPUT_LIMIT: usize = gent_types::MAX_PROMPT_BYTES
    - gent_drivers::conversation_context_input::MAX_FRESH_CONTEXT_INPUT_BYTES;

pub(crate) fn delivered_text(
    ledger: &impl gent_ports::AgentChatPromptDispatchLedger,
    message: &gent_types::ConversationMessage,
) -> Result<String, gent_ports::LedgerError> {
    Ok(match ledger.goal_beside_user_prompt(&message.message_id)? {
        Some(goal) => gent_core::prompt_with_goal_note(&message.text, &goal),
        None => message.text.clone(),
    })
}

pub(crate) fn prompt_with_files<'a>(
    prompt: &str,
    files: impl IntoIterator<Item = (&'a str, &'a str, &'a [u8])>,
    workspace: &Path,
    input_limit: usize,
) -> Result<String, String> {
    let mut value = prompt.to_owned();
    for (name, _, bytes) in files
        .into_iter()
        .filter(|(_, media_type, _)| !image(media_type))
    {
        value.push_str("\n\nAttached file: ");
        value.push_str(name);
        match std::str::from_utf8(bytes) {
            Ok(text) if value.len() + text.len() + 13 <= input_limit => {
                value.push_str("\n```text\n");
                value.push_str(text);
                value.push_str("\n```");
            }
            Ok(_) => {
                value.push_str("\nIt is too long to include here. Its full text is saved at ");
                value.push_str(&saved_file(workspace, name, bytes)?.display().to_string());
                value.push_str("; read it from that file.");
            }
            Err(_) => {
                value.push_str("\nBinary content is attached but cannot be represented as text.")
            }
        }
    }
    Ok(value)
}

pub(crate) fn turn_files(
    attachments: &[ResolvedTurnAttachment],
) -> impl Iterator<Item = (&str, &str, &[u8])> {
    attachments.iter().map(|attachment| {
        (
            attachment.metadata.display_name.as_str(),
            attachment.metadata.media_type.as_str(),
            attachment.bytes.as_slice(),
        )
    })
}

pub(crate) fn saved_file(workspace: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let unavailable = || "attachment file storage in the workspace is unavailable".to_owned();
    let root = workspace.join(".gent");
    let attachments = root.join("attachments");
    let directory = attachments.join(&hex::encode(Sha256::digest(bytes))[..16]);
    for level in [&root, &attachments, &directory] {
        match std::fs::create_dir(level) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(unavailable());
            }
            _ if redirected(level) => return Err(unavailable()),
            _ => {}
        }
    }
    let ignore = root.join(".gitignore");
    let path = directory.join(file_name(name));
    if redirected(&ignore) || redirected(&path) {
        return Err(unavailable());
    }
    if !ignore.exists() {
        std::fs::write(&ignore, "*\n").map_err(|_| unavailable())?;
    }
    std::fs::write(&path, bytes).map_err(|_| unavailable())?;
    Ok(path)
}

fn redirected(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        }
        #[cfg(not(windows))]
        {
            metadata.file_type().is_symlink()
        }
    })
}

fn file_name(name: &str) -> String {
    let cleaned = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect::<String>();
    if cleaned.trim_start_matches('.').is_empty() {
        "attachment.txt".into()
    } else if windows_device(&cleaned) {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

fn windows_device(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let numbered = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|port| {
            let mut digits = port.chars();
            digits.next().is_some_and(|digit| {
                digit.is_ascii_digit() || matches!(digit, '\u{b9}' | '\u{b2}' | '\u{b3}')
            }) && digits.next().is_none()
        });
    numbered || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
}

pub(crate) fn claurst_images(
    attachments: &[gent_ports::ClaurstPromptAttachment],
) -> Vec<gent_ports::ClaurstPromptAttachment> {
    attachments
        .iter()
        .filter(|attachment| image(&attachment.media_type))
        .cloned()
        .collect()
}

pub(crate) fn codex_local_images(
    attachments: &[ResolvedTurnAttachment],
    root: &Path,
) -> Result<Vec<Value>, String> {
    std::fs::create_dir_all(root).map_err(|_| "provider attachment storage is unavailable")?;
    attachments
        .iter()
        .filter(|attachment| image(&attachment.metadata.media_type))
        .map(|attachment| {
            let path = root.join(&attachment.metadata.digest_sha256);
            std::fs::write(&path, &attachment.bytes)
                .map_err(|_| "provider attachment storage is unavailable")?;
            Ok(json!({"type":"localImage","path":path}))
        })
        .collect()
}

fn image(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

#[cfg(test)]
#[path = "provider_attachments_tests.rs"]
mod tests;
