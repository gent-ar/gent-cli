use std::{collections::BTreeMap, fs, path::Path};

use crate::chat::{Daemon, chat, repository_whose_files_hang_git, wait_until};

const ANSWERS: &str =
    "SELECT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage' ORDER BY rowid";
const CHECKPOINTS: &str =
    "SELECT boundary || ' ' || edit_position FROM agent_chat_file_checkpoints ORDER BY rowid";

fn contents(directory: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(contents(&path));
        } else {
            found.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    found
}

#[tokio::test]
async fn a_turn_starts_and_ends_without_git_reading_the_project_or_writing_its_repository() {
    let (chat, untraced) = chat().await;
    untraced.kill();
    let data_dir = &chat.data_dir;
    let trace = data_dir.join("git-trace");
    let mut daemon = Daemon::launch(data_dir, &chat.claude, &[("GIT_TRACE2_EVENT", &trace)]).await;
    let root = data_dir.parent().unwrap().join("repository");
    repository_whose_files_hang_git(&root);
    fs::write(root.join(".git/wait"), "").unwrap();
    fs::write(root.join("notes.txt"), "edited before the message").unwrap();
    fs::write(root.join("untracked.mov"), vec![b'x'; 8 * 1024 * 1024]).unwrap();
    let repository = contents(&root.join(".git"));

    let conversation = daemon.create(&root, "large").await["conversationId"]
        .as_str()
        .unwrap()
        .to_owned();
    daemon.prompt("sendPrompt", &conversation, "CODE-A").await;
    wait_until("the turn answers", data_dir, ANSWERS, &["recall: CODE-A"]).await;
    wait_until(
        "both ends of the turn are kept",
        data_dir,
        CHECKPOINTS,
        &["turnStart 0", "turnEnd 0"],
    )
    .await;

    assert_eq!(contents(&root.join(".git")), repository);
    let ran = fs::read_to_string(&trace).unwrap_or_default();
    for command in [
        "add",
        "write-tree",
        "commit-tree",
        "update-ref",
        "hash-object",
    ] {
        assert!(!ran.contains(&format!("\"{command}\"")), "{command}: {ran}");
    }
    daemon.kill();
}
