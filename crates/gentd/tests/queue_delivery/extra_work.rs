use std::time::{Duration, Instant};

use crate::chat::{chat, query, wait_for, wait_until};
use serde_json::json;

#[tokio::test]
async fn a_stop_that_crosses_the_turn_result_answers_nothing_that_was_waiting() {
    let (chat, mut daemon) = chat().await;
    let (data_dir, conversation) = (&chat.data_dir, &chat.conversation);
    daemon.prompt("sendPrompt", conversation, "CROSS").await;
    wait_until(
        "the turn answers",
        data_dir,
        "SELECT DISTINCT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage'",
        &["crossing "],
    )
    .await;
    for text in ["Remember CODE-GREEN", "Remember CODE-WHITE"] {
        daemon.prompt("queuePrompt", conversation, text).await;
    }
    wait_until(
        "both messages are written into the running turn",
        data_dir,
        "SELECT state FROM agent_chat_prompt_dispatches WHERE state <> 'started'",
        &["launching", "launching"],
    )
    .await;
    daemon
        .ask(
            "interrupt",
            json!({
                "requestId": "stop",
                "receiptId": "stop",
                "conversationId": conversation,
                "runId": chat.run,
            }),
        )
        .await;
    wait_until(
        "both messages return to the composer",
        data_dir,
        "SELECT json_extract(payload, '$.text') FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'promptWithdrawn' ORDER BY cursor",
        &["Remember CODE-GREEN", "Remember CODE-WHITE"],
    )
    .await;
    daemon.prompt("sendPrompt", conversation, "after").await;
    wait_until(
        "a message sent after the stop runs",
        data_dir,
        "SELECT t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.text = 'after'",
        &["completed"],
    )
    .await;
    assert_eq!(
        query(
            data_dir,
            "SELECT payload FROM conversation_activity_facts WHERE json_extract(payload, '$.type') IN ('promptReleased', 'promptSteered') AND json_extract(payload, '$.messageId') NOT IN (SELECT message_id FROM conversation_messages WHERE text = 'after')"
        ),
        Vec::<String>::new()
    );
    daemon.kill();
}

#[tokio::test]
async fn a_conversation_goes_on_while_its_title_is_being_written_and_its_removal_ends_that() {
    let (chat, mut daemon) = chat().await;
    let (data_dir, conversation) = (&chat.data_dir, &chat.conversation);
    let title_running = chat.cli.join("title-running");
    std::fs::write(chat.cli.join("titles-wait"), "").unwrap();
    let started = Instant::now();
    for text in ["first", "second"] {
        daemon.prompt("sendPrompt", conversation, text).await;
        wait_until(
            "the turn completes",
            data_dir,
            &format!("SELECT t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.text = '{text}'"),
            &["completed"],
        )
        .await;
        wait_for(&title_running, true).await;
    }
    assert!(started.elapsed() < Duration::from_secs(20));
    while std::fs::remove_file(&title_running).is_err() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    wait_for(&title_running, true).await;
    daemon
        .ask(
            "archiveConversation",
            json!({
                "requestId": "remove",
                "receiptId": "remove",
                "conversationId": conversation,
            }),
        )
        .await;
    wait_for(&title_running, false).await;
    daemon.kill();
}
