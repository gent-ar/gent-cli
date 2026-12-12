use std::path::Path;

use gent_types::AttachmentMetadata;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    ResolvedTurnAttachment, claude_content, codex_local_images, file_name, prompt_with_files,
};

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

fn redirect(link: &Path, target: &Path) {
    #[cfg(windows)]
    assert!(
        gent_types::hidden_command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn a_redirected_gent_directory_is_refused_and_nothing_is_written_through_it() {
    let text = "x".repeat(4_096);
    for redirected in [&[".gent"][..], &[".gent", "attachments"]] {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = redirected
            .iter()
            .fold(workspace.path().to_path_buf(), |path, part| path.join(part));
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        redirect(&link, outside.path());
        let files = [("notes.txt", "text/plain", text.as_bytes())];
        assert!(
            prompt_with_files("Read this", files, workspace.path(), 1_024).is_err(),
            "{redirected:?}"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}

#[test]
fn windows_device_names_never_become_attachment_file_names() {
    for name in [
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "aux",
        "PRN.md",
        "COM1.log",
        "lpt9",
        "COM\u{b9}.txt",
    ] {
        let saved = file_name(name);
        let base = saved.split('.').next().unwrap().to_ascii_uppercase();
        assert!(saved.starts_with('_'), "{name} became {saved}");
        assert_ne!(base, name.split('.').next().unwrap().to_ascii_uppercase());
    }
    assert_eq!(file_name("console.txt"), "console.txt");
    assert_eq!(file_name("COM10.txt"), "COM10.txt");
}
