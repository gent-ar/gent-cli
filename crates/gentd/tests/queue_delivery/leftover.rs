use serde_json::json;

use crate::after_a_kill::heard;
use crate::chat::{Chat, Daemon, chat, query, wait_until};

const OPEN_TURNS: &str =
    "SELECT CAST(host_epoch AS TEXT) FROM turns WHERE phase = 'active' ORDER BY rowid";

async fn holding(daemon: &mut Daemon, chat: &Chat, text: &str) {
    daemon.prompt("sendPrompt", &chat.conversation, text).await;
    wait_until(
        text,
        &chat.data_dir,
        &format!("SELECT DISTINCT e.text FROM agent_chat_transcript_events e JOIN conversation_messages m ON m.turn_id = e.turn_id WHERE m.text = '{text}' AND e.kind = 'assistantMessage'"),
        &["holding "],
    )
    .await;
}

async fn completes(chat: &Chat, text: &str) {
    wait_until(
        text,
        &chat.data_dir,
        &format!("SELECT t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.text = '{text}'"),
        &["completed"],
    )
    .await;
    assert_eq!(heard(chat, text), 1);
}

#[tokio::test]
async fn turns_cut_by_earlier_kills_hold_nothing_back() {
    let (chat, mut daemon) = chat().await;
    for round in 1..=2 {
        holding(&mut daemon, &chat, &format!("HOLD {round} for the kill")).await;
        daemon.kill();
        daemon = Daemon::start(&chat.data_dir, &chat.claude).await;
        assert_eq!(query(&chat.data_dir, OPEN_TURNS).len(), round);

        let queued = format!("queued {round}");
        daemon
            .prompt("queuePrompt", &chat.conversation, &queued)
            .await;
        completes(&chat, &queued).await;

        holding(&mut daemon, &chat, &format!("HOLD {round} for the press")).await;
        let pressed = format!("pressed {round}");
        let message_id = daemon
            .prompt("queuePrompt", &chat.conversation, &pressed)
            .await;
        daemon
            .ask(
                "steerQueuedPrompt",
                json!({
                    "requestId": format!("press-{round}"),
                    "receiptId": format!("press-{round}"),
                    "conversationId": chat.conversation,
                    "messageId": message_id,
                }),
            )
            .await;
        completes(&chat, &pressed).await;

        holding(&mut daemon, &chat, &format!("HOLD {round} for the stop")).await;
        daemon
            .ask(
                "interrupt",
                json!({
                    "requestId": format!("stop-{round}"),
                    "receiptId": format!("stop-{round}"),
                    "conversationId": chat.conversation,
                    "runId": chat.run,
                }),
            )
            .await;
        wait_until(
            "the stopped turn ends",
            &chat.data_dir,
            &format!("SELECT t.phase FROM turns t JOIN conversation_messages m ON m.turn_id = t.turn_id WHERE m.text = 'HOLD {round} for the stop'"),
            &["interrupted"],
        )
        .await;
        let sent = format!("sent {round}");
        daemon.prompt("sendPrompt", &chat.conversation, &sent).await;
        completes(&chat, &sent).await;
        assert_eq!(
            query(
                &chat.data_dir,
                &format!(
                    "SELECT r.disposition FROM agent_chat_prompt_receipts r JOIN conversation_messages m ON m.message_id = r.message_id WHERE m.text = '{sent}'"
                )
            ),
            ["send"]
        );
    }
    daemon.kill();
}
