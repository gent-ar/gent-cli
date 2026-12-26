use std::{path::PathBuf, time::Duration};

use crate::chat::{
    Chat, Daemon, chat, query, repository_whose_snapshots_wait, wait_for, wait_until,
};
use serde_json::{Value, json};

const OPEN: &str = "SELECT m.text FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE t.phase = 'active'";
const ANSWERS: &str =
    "SELECT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage' ORDER BY rowid";

struct Slow {
    chat: Chat,
    root: PathBuf,
    conversation: Value,
}

impl Slow {
    async fn start() -> (Self, Daemon) {
        let (chat, mut daemon) = chat().await;
        let root = chat.data_dir.parent().unwrap().join("repository");
        repository_whose_snapshots_wait(&root);
        let conversation = daemon.create(&root, "slow").await;
        std::fs::write(root.join(".git/wait"), "").unwrap();
        std::fs::write(root.join("notes.txt"), "edited before the message").unwrap();
        let slow = Self {
            chat,
            root,
            conversation,
        };
        (slow, daemon)
    }

    fn id(&self) -> &str {
        self.conversation["conversationId"].as_str().unwrap()
    }

    async fn send(&self, daemon: &mut Daemon, kind: &str, text: &str) -> String {
        tokio::time::timeout(
            Duration::from_secs(10),
            daemon.prompt(kind, self.id(), text),
        )
        .await
        .expect("the reply waited for the snapshot")
    }

    fn finish_snapshot(&self) {
        std::fs::remove_file(self.root.join(".git/wait")).unwrap();
    }
}

#[tokio::test]
async fn a_message_opens_its_turn_while_its_snapshot_hangs_and_stop_takes_it_back() {
    let (slow, mut daemon) = Slow::start().await;
    let data_dir = &slow.chat.data_dir;
    slow.send(&mut daemon, "sendPrompt", "CODE-A").await;
    assert_eq!(query(data_dir, OPEN), ["CODE-A"]);
    wait_for(&slow.root.join(".git/waiting"), true).await;
    assert_eq!(query(data_dir, ANSWERS), Vec::<String>::new());

    let stop = daemon.ask(
        "interrupt",
        json!({
            "requestId": "stop",
            "receiptId": "stop",
            "conversationId": slow.id(),
            "runId": slow.conversation["runId"],
        }),
    );
    tokio::time::timeout(Duration::from_secs(10), stop)
        .await
        .expect("Stop waited for the snapshot");
    wait_until("Stop leaves no turn open", data_dir, OPEN, &[]).await;
    slow.finish_snapshot();
    slow.send(&mut daemon, "sendPrompt", "CODE-B").await;
    wait_until(
        "only the later message runs",
        data_dir,
        "SELECT m.text || ' ' || t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id ORDER BY m.text",
        &["CODE-A interrupted", "CODE-B completed"],
    )
    .await;
    assert_eq!(query(data_dir, ANSWERS).len(), 1);
    daemon.kill();
}

#[tokio::test]
async fn send_now_during_a_hanging_snapshot_loses_no_message() {
    let (slow, mut daemon) = Slow::start().await;
    let data_dir = &slow.chat.data_dir;
    slow.send(&mut daemon, "sendPrompt", "CODE-A").await;
    let pressed = slow.send(&mut daemon, "queuePrompt", "CODE-B").await;
    let send_now = daemon.ask(
        "steerQueuedPrompt",
        json!({
            "requestId": "now",
            "receiptId": "now",
            "conversationId": slow.id(),
            "messageId": pressed,
        }),
    );
    tokio::time::timeout(Duration::from_secs(10), send_now)
        .await
        .expect("Send now waited for the snapshot");
    slow.finish_snapshot();
    wait_until(
        "every message ran once",
        data_dir,
        "SELECT m.text || ' ' || d.state FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id ORDER BY m.text",
        &["CODE-A settled", "CODE-B settled"],
    )
    .await;
    daemon.kill();
}

#[tokio::test]
async fn a_message_killed_with_its_snapshot_unfinished_is_answered_after_the_restart() {
    let (slow, mut first) = Slow::start().await;
    slow.send(&mut first, "sendPrompt", "CODE-A").await;
    wait_for(&slow.root.join(".git/waiting"), true).await;
    first.kill();
    slow.finish_snapshot();
    let second = Daemon::start(&slow.chat.data_dir, &slow.chat.claude).await;
    wait_until(
        "the message is answered once",
        &slow.chat.data_dir,
        ANSWERS,
        &["recall: CODE-A"],
    )
    .await;
    second.kill();
}

#[tokio::test]
async fn a_later_turn_runs_no_more_git_processes_than_an_early_one() {
    let (slow, untraced) = Slow::start().await;
    untraced.kill();
    slow.finish_snapshot();
    let data_dir = &slow.chat.data_dir;
    let trace = data_dir.join("git-trace");
    let mut daemon = Daemon::launch(data_dir, &slow.chat.claude, Some(&trace)).await;
    let started = || {
        std::fs::read_to_string(&trace)
            .unwrap()
            .matches("\"event\":\"start\"")
            .count()
    };
    let mut processes = Vec::new();
    let mut before = 0;
    for turn in 1..=12 {
        slow.send(&mut daemon, "sendPrompt", &format!("turn {turn}"))
            .await;
        wait_until(
            "the turn ends with its snapshot",
            data_dir,
            "SELECT CAST(COUNT(*) AS TEXT) FROM agent_chat_file_checkpoints WHERE boundary = 'turnEnd'",
            &[&turn.to_string()],
        )
        .await;
        std::fs::write(slow.root.join("notes.txt"), format!("edited {turn}")).unwrap();
        let after = started();
        processes.push(after - before);
        before = after;
    }
    let of = |turns: std::ops::Range<usize>| processes[turns].iter().sum::<usize>();
    assert!(of(1..5) > 0, "{processes:?}");
    assert!(of(8..12) <= of(1..5) + 4, "{processes:?}");
    daemon.kill();
}

#[tokio::test]
async fn a_turn_runs_while_its_snapshot_is_filed_and_the_snapshot_keeps_the_files_from_before() {
    let (slow, mut daemon) = Slow::start().await;
    slow.finish_snapshot();
    let hooks = slow.root.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let filing = hooks.join("filing");
    std::fs::write(&filing, "").unwrap();
    let hook = hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        "#!/bin/sh\nwhile test -e .git/hooks/filing; do sleep 0.1; done\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    slow.send(&mut daemon, "sendPrompt", "CODE-A").await;
    let data_dir = &slow.chat.data_dir;
    wait_until("the turn answers", data_dir, ANSWERS, &["recall: CODE-A"]).await;
    let checkpoints = "SELECT boundary FROM agent_chat_file_checkpoints ORDER BY rowid";
    assert_eq!(query(data_dir, checkpoints), Vec::<String>::new());
    std::fs::write(slow.root.join("notes.txt"), "edited by the turn").unwrap();
    std::fs::remove_file(&filing).unwrap();

    wait_until(
        "the start is filed before the end",
        data_dir,
        checkpoints,
        &["turnStart", "turnEnd"],
    )
    .await;
    let start = query(
        data_dir,
        "SELECT commit_oid FROM agent_chat_file_checkpoints WHERE boundary = 'turnStart'",
    );
    let shown = std::process::Command::new("git")
        .args(["show", &format!("{}:notes.txt", start[0])])
        .current_dir(&slow.root)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout),
        "edited before the message"
    );
    daemon.kill();
}
