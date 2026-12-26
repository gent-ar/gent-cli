use std::time::Duration;

use crate::chat::{Client, Daemon, chat, query, wait_until};
use serde_json::{Value, json};

async fn held(cli: &std::path::Path, expected: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let found = std::fs::read_to_string(cli.join("held")).unwrap_or_default();
        if found == expected.to_string() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the provider holds {found:?} of {expected} messages"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn working_children(daemon: &mut Daemon, coordinator: &str) -> Vec<String> {
    let mut children = Vec::new();
    for label in ["one", "two", "three"] {
        let created = daemon
            .ask(
                "createLinkedConversation",
                json!({
                    "requestId": label,
                    "receiptId": label,
                    "parentConversationId": coordinator,
                    "label": label,
                }),
            )
            .await;
        let child = created["conversationId"].as_str().unwrap().to_owned();
        daemon
            .prompt("sendPrompt", &child, &format!("HOLD {label}"))
            .await;
        children.push(child);
    }
    children
}

async fn write_to(daemon: &mut Daemon, coordinator: &str, child: &str, key: &str) -> String {
    let delivered = daemon
        .ask(
            "sendToConversation",
            json!({
                "requestId": key,
                "receiptId": key,
                "fromConversationId": child,
                "targetConversationId": coordinator,
                "message": format!("Question {key}"),
            }),
        )
        .await;
    delivered["messageId"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn messages_for_a_chat_blocked_in_a_wait_end_the_wait_and_join_its_turn() {
    let (chat, mut daemon) = chat().await;
    let (data_dir, coordinator) = (&chat.data_dir, &chat.conversation);
    let children = working_children(&mut daemon, coordinator).await;
    wait_until(
        "every child works",
        data_dir,
        "SELECT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage'",
        &["holding "; 3],
    )
    .await;
    daemon.prompt("sendPrompt", coordinator, "WAITS").await;

    let steered = format!(
        "SELECT json_extract(payload, '$.messageId') FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'promptSteered' AND json_extract(payload, '$.conversationId') = '{coordinator}' ORDER BY cursor"
    );
    let waiting = format!(
        "SELECT d.state FROM agent_chat_prompt_dispatches d JOIN conversation_messages m ON m.message_id = d.message_id WHERE m.conversation_id = '{coordinator}' AND d.state NOT IN ('started', 'settled')"
    );
    let mut sent = Vec::<String>::new();
    for round in ["first", "second"] {
        held(&chat.cli, 0).await;
        let mut waiter = Client::open(data_dir).await;
        let request = json!({
            "requestId": format!("wait-{round}"),
            "fromConversationId": coordinator,
            "conversationIds": children,
            "timeoutSeconds": 20,
        });
        let wait = tokio::spawn(async move { waiter.ask("waitForConversations", request).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!wait.is_finished(), "the {round} wait ended unasked");

        for (index, child) in children.iter().enumerate() {
            let key = format!("{round}-{index}");
            sent.push(write_to(&mut daemon, coordinator, child, &key).await);
        }
        let ended: Value = wait.await.unwrap();
        assert_eq!(ended["messageWaiting"], true, "{round}: {ended}");
        assert_eq!(ended["timedOut"], false, "{round}: {ended}");

        held(&chat.cli, children.len()).await;
        assert_eq!(query(data_dir, &waiting), ["launching"; 3]);
        std::fs::write(chat.cli.join("wait-ended"), "").unwrap();
        let expected = sent.iter().map(String::as_str).collect::<Vec<_>>();
        wait_until(
            "the running turn takes every message once",
            data_dir,
            &steered,
            &expected,
        )
        .await;
        assert_eq!(query(data_dir, &waiting), Vec::<String>::new());
    }
    let turn = format!(
        "SELECT t.turn_id FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.conversation_id = '{coordinator}' AND m.text = 'WAITS' AND t.phase = 'completed'"
    );
    let joined = query(
        data_dir,
        &format!(
            "SELECT DISTINCT json_extract(payload, '$.turnId') FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'promptSteered' AND json_extract(payload, '$.conversationId') = '{coordinator}'"
        ),
    );
    assert_eq!(joined.len(), 1);
    wait_until(
        "the turn that waited took them all and ends",
        data_dir,
        &turn,
        &[joined[0].as_str()],
    )
    .await;
    daemon.kill();
}
