use std::path::{Path, PathBuf};

use gent_ports::{AttachmentBlobStore, AttachmentLedger};
use gent_types::AttachmentMetadata;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedTurnAttachment {
    pub(crate) metadata: AttachmentMetadata,
    bytes: Vec<u8>,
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
        .map(|metadata| {
            let bytes = blobs
                .read_attachment_blob(&metadata.storage_key)
                .map_err(|_| "attachment content is unavailable".to_owned())?;
            (bytes.len() as u64 == metadata.byte_len
                && hex::encode(Sha256::digest(&bytes)) == metadata.digest_sha256)
                .then_some(ResolvedTurnAttachment { metadata, bytes })
                .ok_or_else(|| "attachment content verification failed".to_owned())
        })
        .collect()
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

fn saved_file(workspace: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let unavailable = |_| "attachment file storage in the workspace is unavailable".to_owned();
    let root = workspace.join(".gent");
    let directory = root
        .join("attachments")
        .join(&hex::encode(Sha256::digest(bytes))[..16]);
    std::fs::create_dir_all(&directory).map_err(unavailable)?;
    let ignore = root.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, "*\n").map_err(unavailable)?;
    }
    let path = directory.join(file_name(name));
    std::fs::write(&path, bytes).map_err(unavailable)?;
    Ok(path)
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
    } else {
        cleaned
    }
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
mod tests {
    use std::path::Path;

    use gent_types::AttachmentMetadata;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    use super::{ResolvedTurnAttachment, claude_content, codex_local_images, prompt_with_files};

    fn image(bytes: &[u8]) -> ResolvedTurnAttachment {
        ResolvedTurnAttachment {
            metadata: AttachmentMetadata {
                attachment_id: "attachment-a".into(),
                display_name: "image.png".into(),
                media_type: "image/png".into(),
                byte_len: bytes.len() as u64,
                digest_sha256: hex::encode(Sha256::digest(bytes)),
                storage_key: "sha256/image".into(),
            },
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn claude_images_are_base64_content_blocks() {
        let attachments = vec![image(b"png")];

        assert_eq!(
            claude_content(&attachments),
            vec![
                json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"cG5n"}})
            ]
        );
    }

    #[test]
    fn codex_images_are_materialized_only_under_the_owned_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("owned");
        let attachments = vec![image(b"png")];

        let encoded = codex_local_images(&attachments, &root).unwrap();
        let path = encoded[0]["path"].as_str().unwrap();

        assert_eq!(encoded[0]["type"], "localImage");
        assert!(Path::new(path).starts_with(&root));
        assert_eq!(std::fs::read(path).unwrap(), b"png");
        assert!(!encoded[0].to_string().contains("attachment-a"));
    }

    #[test]
    fn text_attachments_are_inlined_within_the_input_limit() {
        let workspace = tempfile::tempdir().unwrap();
        let files = [("notes.txt", "text/plain", b"notes".as_slice())];
        let prompt = prompt_with_files("Read this", files, workspace.path(), 64).unwrap();
        assert!(prompt.contains("Attached file: notes.txt\n```text\nnotes\n```"));
        assert!(prompt.len() <= 64);
        let images = [("image.png", "image/png", b"png".as_slice())];
        assert_eq!(
            prompt_with_files("Read this", images, workspace.path(), 64).unwrap(),
            "Read this"
        );
        assert!(!workspace.path().join(".gent").exists());
    }

    #[test]
    fn a_text_attachment_past_the_input_limit_is_saved_in_the_workspace_and_named_by_path() {
        let workspace = tempfile::tempdir().unwrap();
        let text = format!("{}END-MARKER", "x".repeat(4_096));
        let files = [("../Pasted text.html", "text/html", text.as_bytes())];
        let prompt = prompt_with_files("Read this", files, workspace.path(), 1_024).unwrap();
        let path = prompt
            .split("saved at ")
            .nth(1)
            .and_then(|tail| tail.split("; read it").next())
            .unwrap();
        assert!(Path::new(path).starts_with(workspace.path().join(".gent").join("attachments")));
        assert!(path.ends_with("Pasted_text.html"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        assert!(!prompt.contains("END-MARKER"));
        assert_eq!(
            std::fs::read_to_string(workspace.path().join(".gent").join(".gitignore")).unwrap(),
            "*\n"
        );
    }
}
