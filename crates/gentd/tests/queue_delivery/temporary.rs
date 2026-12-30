use std::path::Path;

use serde_json::{Value, json};

use crate::chat::{Chat, Daemon, chat, fake_provider, query, wait_for, wait_until};

const FAKE_CODEX: &str = include_str!("../../testdata/fake-codex-app-server.py");

async fn temporary(daemon: &mut Daemon, chat: &Chat, selection: Value) -> (String, String) {
    let workspace = chat.data_dir.parent().unwrap().join("workspace");
    let created = daemon
        .ask(
            "createConversation",
            json!({
                "requestId": "inline",
                "receiptId": "inline",
                "workspacePath": workspace,
                "selection": selection,
                "temporary": true,
            }),
        )
        .await;
    let name = |field: &str| created[field].as_str().unwrap().to_owned();
    (name("conversationId"), name("runId"))
}

fn traces(data_dir: &Path, conversation: &str, run: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (table, column, id) in [
        ("conversations", "conversation_id", conversation),
        ("agent_chat_conversations", "conversation_id", conversation),
        (
            "agent_chat_temporary_conversations",
            "conversation_id",
            conversation,
        ),
        ("turns", "conversation_id", conversation),
        ("conversation_messages", "conversation_id", conversation),
        (
            "agent_chat_transcript_events",
            "conversation_id",
            conversation,
        ),
        (
            "agent_chat_projection_events",
            "conversation_id",
            conversation,
        ),
        (
            "conversation_activity_facts",
            "conversation_id",
            conversation,
        ),
        ("conversation_artifacts", "conversation_id", conversation),
        ("runs", "run_id", run),
        ("run_lifecycle_facts", "run_id", run),
        ("run_session_bindings", "run_id", run),
        ("run_leases", "run_id", run),
        ("agent_chat_run_selections", "run_id", run),
    ] {
        found.extend(query(
            data_dir,
            &format!("SELECT '{table}' FROM {table} WHERE {column} = '{id}'"),
        ));
    }
    found.extend(query(
        data_dir,
        &format!("SELECT kind FROM events WHERE instr(payload, '{conversation}') > 0 OR instr(payload, '{run}') > 0"),
    ));
    found
}

fn turn_of(text: &str) -> String {
    format!(
        "SELECT t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.text = '{text}'"
    )
}

#[tokio::test]
async fn discarding_a_running_temporary_conversation_stops_its_provider_and_leaves_no_trace() {
    let (chat, mut daemon) = chat().await;
    let (inline, run) = temporary(&mut daemon, &chat, claude()).await;
    daemon.prompt("sendPrompt", &inline, "WAITS inline").await;
    let held = chat.cli.join("held");
    wait_for(&held, true).await;
    assert_ne!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    let discarded = daemon
        .ask(
            "discardConversation",
            json!({"requestId": "discard", "conversationId": inline}),
        )
        .await;
    assert_eq!(
        discarded,
        json!({"requestId": "discard", "conversationId": inline})
    );
    wait_for(&held, false).await;
    assert_eq!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    daemon
        .prompt("sendPrompt", &chat.conversation, "after")
        .await;
    wait_until(
        "the kept conversation answers",
        &chat.data_dir,
        &turn_of("after"),
        &["completed"],
    )
    .await;
    assert_eq!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    let again = daemon
        .ask(
            "discardConversation",
            json!({"requestId": "again", "conversationId": inline}),
        )
        .await;
    assert_eq!(again["conversationId"], inline.as_str());
    daemon.kill();
}

#[tokio::test]
async fn a_restart_removes_a_temporary_conversation_the_client_never_discarded() {
    let (chat, mut daemon) = chat().await;
    let (inline, run) = temporary(&mut daemon, &chat, claude()).await;
    daemon.prompt("sendPrompt", &inline, "left behind").await;
    wait_until(
        "the temporary turn completes",
        &chat.data_dir,
        &turn_of("left behind"),
        &["completed"],
    )
    .await;
    daemon.kill();
    let daemon = Daemon::start(&chat.data_dir, &chat.claude).await;
    assert_eq!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    assert_eq!(
        query(
            &chat.data_dir,
            &format!(
                "SELECT conversation_id FROM conversations WHERE conversation_id = '{}'",
                chat.conversation
            ),
        ),
        vec![chat.conversation.clone()]
    );
    daemon.kill();
}

fn claude() -> Value {
    json!({"provider": "claude", "model": "haiku", "effort": "medium", "mode": "agent"})
}

async fn launch_serving(cli: &Path, text: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let requests = std::fs::read_to_string(cli.join("requests.jsonl")).unwrap_or_default();
        let serving = requests.lines().find_map(|line| {
            let request: Value = serde_json::from_str(line).ok()?;
            (request["method"] == "turn/start" && request["params"].to_string().contains(text))
                .then(|| request["launch"].as_str().unwrap().to_owned())
        });
        if let Some(launch) = serving {
            return launch;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no Codex turn for {text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn discarding_a_running_temporary_codex_conversation_stops_it_and_saves_no_thread() {
    let (chat, first) = chat().await;
    first.kill();
    let codex = fake_provider(&chat.cli, "codex", FAKE_CODEX);
    let mut daemon = Daemon::launch(
        &chat.data_dir,
        &chat.claude,
        &[("GENT_CODEX_EXECUTABLE", &codex)],
    )
    .await;
    let selection =
        json!({"provider": "codex", "model": "gpt-5.6", "effort": "medium", "mode": "agent"});
    let (inline, run) = temporary(&mut daemon, &chat, selection).await;
    daemon.prompt("sendPrompt", &inline, "HOLD inline").await;
    let alive = chat.cli.join(format!(
        "alive-{}",
        launch_serving(&chat.cli, "HOLD inline").await
    ));
    wait_for(&alive, true).await;
    assert_ne!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    let discarded = daemon
        .ask(
            "discardConversation",
            json!({"requestId": "discard", "conversationId": inline}),
        )
        .await;
    assert_eq!(discarded["conversationId"], inline.as_str());
    wait_for(&alive, false).await;
    assert_eq!(traces(&chat.data_dir, &inline, &run), Vec::<String>::new());
    assert_eq!(
        std::fs::read_dir(chat.cli.join("threads")).unwrap().count(),
        0
    );
    assert_eq!(
        std::fs::read_dir(chat.cli.join("ephemeral"))
            .unwrap()
            .count(),
        1
    );
    daemon.kill();
}

#[tokio::test]
async fn a_temporary_claude_conversation_saves_no_session_and_gets_no_title() {
    let (chat, mut daemon) = chat().await;
    let (inline, run) = temporary(&mut daemon, &chat, claude()).await;
    daemon.prompt("sendPrompt", &inline, "unsaved").await;
    wait_until(
        "the temporary turn completes",
        &chat.data_dir,
        &turn_of("unsaved"),
        &["completed"],
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let launches = std::fs::read_to_string(chat.cli.join("launches.jsonl")).unwrap();
    let sessions = launches
        .lines()
        .filter(|launch| launch.contains("--input-format"))
        .collect::<Vec<_>>();
    assert_eq!(sessions.len(), 1, "{launches}");
    assert!(
        sessions[0].contains("--no-session-persistence"),
        "{launches}"
    );
    let session = query(
        &chat.data_dir,
        &format!("SELECT provider_session_id FROM run_session_bindings WHERE run_id = '{run}'"),
    );
    assert_eq!(session.len(), 1);
    let saved = chat
        .cli
        .join("sessions")
        .join(format!("{}.jsonl", session[0]));
    assert!(!saved.exists(), "{}", saved.display());
    daemon.kill();
}
