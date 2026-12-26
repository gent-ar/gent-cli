use std::time::{Duration, Instant};

use serde_json::json;

use crate::chat::{
    Chat, Daemon, chat, query, repository_whose_snapshots_wait, wait_for, wait_until,
};

#[tokio::test]
async fn messages_written_into_a_turn_end_with_it_and_are_never_asked_again() {
    let (chat, mut first) = chat().await;
    first.prompt("sendPrompt", &chat.conversation, "HOLD").await;
    wait_until("the held turn answers", &chat.data_dir, HELD, &["holding "]).await;
    let written = ["Remember CODE-A", "Remember CODE-B", "continue"];
    let mut queued = Vec::new();
    for text in written {
        queued.push(first.prompt("queuePrompt", &chat.conversation, text).await);
    }
    wait_until(
        "every message is written into the running turn",
        &chat.data_dir,
        "SELECT state FROM agent_chat_prompt_dispatches WHERE state <> 'started'",
        &["launching", "launching", "launching"],
    )
    .await;
    first.kill();

    let mut second = Daemon::start(&chat.data_dir, &chat.claude).await;
    assert_eq!(
        query(
            &chat.data_dir,
            "SELECT json_extract(payload, '$.messageId') FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'promptSteered' AND json_extract(payload, '$.turnId') = (SELECT turn_id FROM conversation_messages WHERE text = 'HOLD') ORDER BY cursor"
        ),
        queued
    );
    second
        .prompt("sendPrompt", &chat.conversation, "what now")
        .await;
    wait_until(
        "only the next message is answered",
        &chat.data_dir,
        ANSWERS,
        &["recall: nothing"],
    )
    .await;
    assert_eq!(written.map(|text| heard(&chat, text)), [0, 0, 0]);
    assert_eq!(
        query(&chat.data_dir, NEITHER_ANSWERED_NOR_ENDED_BY_THE_RESTART),
        Vec::<String>::new()
    );
    second.kill();
}

const HELD: &str =
    "SELECT DISTINCT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage'";
const ANSWERS: &str = "SELECT text FROM agent_chat_transcript_events WHERE kind = 'assistantMessage' AND text LIKE 'recall:%' AND is_partial = 0 ORDER BY cursor";

pub fn sessions(chat: &Chat) -> Vec<Vec<String>> {
    std::fs::read_dir(chat.cli.join("sessions"))
        .into_iter()
        .flatten()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .map(|session| {
            session
                .lines()
                .filter_map(|line| serde_json::from_str::<String>(line).ok())
                .map(|text| match text.rsplit_once("Current user prompt:\n") {
                    Some((_, prompt)) => prompt.into(),
                    None => text,
                })
                .collect()
        })
        .collect()
}

pub fn heard(chat: &Chat, text: &str) -> usize {
    sessions(chat)
        .iter()
        .flatten()
        .filter(|heard| *heard == text)
        .count()
}

async fn a_message_already_handed_over_is_not_repeated_but_remembered(
    stage: &str,
    never_written: &[&str],
    answers: &[&str],
) {
    let (chat, mut first) = chat().await;
    let handed_over = format!("{stage} CODE-ONE");
    first
        .prompt("sendPrompt", &chat.conversation, &handed_over)
        .await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while heard(&chat, &handed_over) == 0 {
        assert!(Instant::now() < deadline, "Claude heard nothing");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if stage == "HOLD" {
        wait_until("the answer begins", &chat.data_dir, HELD, &["holding "]).await;
    }
    for text in never_written {
        first.prompt("queuePrompt", &chat.conversation, text).await;
    }
    first.kill();

    let mut second = Daemon::start(&chat.data_dir, &chat.claude).await;
    let (_, before) = answers.split_last().unwrap();
    wait_until(
        "the messages behind it are answered, in order",
        &chat.data_dir,
        ANSWERS,
        before,
    )
    .await;
    second
        .prompt("sendPrompt", &chat.conversation, "what do you know")
        .await;
    wait_until(
        "the next message continues the session",
        &chat.data_dir,
        ANSWERS,
        answers,
    )
    .await;
    assert_eq!(heard(&chat, &handed_over), 1);
    second.kill();
}

#[tokio::test]
async fn killed_directly_after_a_message_was_written() {
    let remembered = "recall: CODE-ONE,CODE-THREE,CODE-TWO";
    a_message_already_handed_over_is_not_repeated_but_remembered(
        "MUTE",
        &["behind CODE-TWO", "behind CODE-THREE"],
        &["recall: CODE-ONE,CODE-TWO", remembered, remembered],
    )
    .await;
}

#[tokio::test]
async fn killed_after_the_session_began_and_before_any_answer() {
    a_message_already_handed_over_is_not_repeated_but_remembered(
        "SILENT",
        &[],
        &["recall: CODE-ONE"],
    )
    .await;
}

#[tokio::test]
async fn killed_in_the_middle_of_the_answer() {
    a_message_already_handed_over_is_not_repeated_but_remembered(
        "HOLD",
        &[],
        &["recall: CODE-ONE"],
    )
    .await;
}

#[tokio::test]
async fn killed_before_a_waiting_message_was_written() {
    let (chat, mut first) = chat().await;
    let root = chat.data_dir.parent().unwrap().join("repository");
    repository_whose_snapshots_wait(&root);
    let conversation = first.create(&root, "waiting").await["conversationId"]
        .as_str()
        .unwrap()
        .to_owned();
    first.prompt("sendPrompt", &conversation, "HOLD").await;
    wait_until("the held turn answers", &chat.data_dir, HELD, &["holding "]).await;
    std::fs::write(root.join(".git/wait"), "").unwrap();
    std::fs::write(root.join("notes.txt"), "edited by the turn").unwrap();
    let waiting = ["wait CODE-A", "wait CODE-B"];
    for text in waiting {
        first.prompt("queuePrompt", &conversation, text).await;
    }
    wait_for(&root.join(".git/waiting"), true).await;
    first.kill();
    assert_eq!(query(&chat.data_dir, NEVER_WRITTEN), waiting);
    std::fs::remove_file(root.join(".git/wait")).unwrap();

    let second = Daemon::start(&chat.data_dir, &chat.claude).await;
    wait_until(
        "the waiting messages run by themselves, in order",
        &chat.data_dir,
        ANSWERS,
        &["recall: CODE-A", "recall: CODE-A,CODE-B"],
    )
    .await;
    assert_eq!(waiting.map(|text| heard(&chat, text)), [1, 1]);
    second.kill();
}

#[tokio::test]
async fn killed_while_a_message_waited_for_a_new_model() {
    let (chat, mut first) = chat().await;
    first.prompt("sendPrompt", &chat.conversation, "HOLD").await;
    wait_until("the held turn answers", &chat.data_dir, HELD, &["holding "]).await;
    first
        .ask(
            "switchSelection",
            json!({
                "requestId": "switch",
                "receiptId": "switch",
                "conversationId": chat.conversation,
                "parentRunId": chat.run,
                "selection": {"provider": "claude", "model": "sonnet", "effort": "medium", "mode": "agent"},
                "contextPolicy": "preserve",
            }),
        )
        .await;
    first
        .prompt("queuePrompt", &chat.conversation, "waits CODE-A")
        .await;
    first.kill();

    let second = Daemon::start(&chat.data_dir, &chat.claude).await;
    wait_until(
        "the waiting message runs by itself",
        &chat.data_dir,
        ANSWERS,
        &["recall: CODE-A"],
    )
    .await;
    assert_eq!(heard(&chat, "waits CODE-A"), 1);
    let launches = std::fs::read_to_string(chat.cli.join("launches.jsonl")).unwrap();
    let last = launches
        .lines()
        .rfind(|launch| launch.contains("--permission-prompt-tool"))
        .unwrap();
    assert!(last.contains("sonnet"), "{last}");
    second.kill();
}

const NEVER_WRITTEN: &str = "SELECT m.text FROM agent_chat_prompt_dispatches d JOIN conversation_messages m USING (message_id) WHERE d.state IN ('awaiting_readiness', 'provisioning', 'pending', 'claimed') ORDER BY d.created_rowid";
const UNSETTLED: &str = "SELECT m.text FROM agent_chat_prompt_dispatches d JOIN conversation_messages m USING (message_id) WHERE d.state IN ('awaiting_readiness', 'provisioning', 'pending') OR (d.state IN ('claimed', 'launching', 'started') AND d.host_epoch = (SELECT epoch FROM host_state))";
const NEITHER_ANSWERED_NOR_ENDED_BY_THE_RESTART: &str = "WITH joined AS (SELECT json_extract(payload, '$.messageId') AS message_id, json_extract(payload, '$.turnId') AS turn_id, json_extract(payload, '$.transcriptCursor') AS after FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'promptSteered') SELECT m.text FROM conversation_messages m LEFT JOIN joined j USING (message_id) JOIN turns t ON t.turn_id = COALESCE(j.turn_id, m.turn_id) WHERE t.phase IN ('completed', 'interrupted', 'cancelled', 'failed') AND NOT EXISTS (SELECT 1 FROM agent_chat_transcript_events e WHERE e.turn_id = t.turn_id AND e.kind = 'assistantMessage' AND e.is_partial = 0 AND e.cursor > COALESCE(j.after, 0))";

#[tokio::test]
async fn whenever_gentd_is_killed_every_message_gets_its_answer_or_the_notice() {
    let (chat, mut daemon) = chat().await;
    let nothing: &[&str] = &[];
    let mut sent = Vec::new();
    for (round, delay) in [0, 40, 300, 600, 1000, 1500, 2200, 3000]
        .into_iter()
        .enumerate()
    {
        let opening = ["SLOW", "HOLD"][round % 2];
        for text in [opening, "two", "three", "four", "five"] {
            let kind = if text == opening {
                "sendPrompt"
            } else {
                "queuePrompt"
            };
            let text = format!("{text} of round {round}");
            daemon.prompt(kind, &chat.conversation, &text).await;
            sent.push(text);
        }
        if opening == "HOLD" {
            wait_until(
                "the turn that never ends by itself has begun",
                &chat.data_dir,
                &format!("SELECT m.text FROM agent_chat_prompt_dispatches d JOIN conversation_messages m USING (message_id) WHERE d.state = 'started' AND m.text = 'HOLD of round {round}'"),
                &[&format!("HOLD of round {round}")],
            )
            .await;
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
        daemon.kill();
        let never_written = query(&chat.data_dir, NEVER_WRITTEN);
        daemon = Daemon::start(&chat.data_dir, &chat.claude).await;
        wait_until(
            &format!("round {round} settles"),
            &chat.data_dir,
            UNSETTLED,
            nothing,
        )
        .await;
        assert_eq!(
            query(&chat.data_dir, NEITHER_ANSWERED_NOR_ENDED_BY_THE_RESTART),
            nothing,
            "round {round}"
        );
        for text in never_written {
            assert_eq!(heard(&chat, &text), 1, "{text} never ran");
        }
        for session in sessions(&chat) {
            let order = session
                .iter()
                .map(|text| sent.iter().position(|sent| sent == text).unwrap())
                .collect::<Vec<_>>();
            assert!(
                order.is_sorted(),
                "round {round} ran out of order: {order:?}"
            );
        }
        for text in &sent {
            assert!(heard(&chat, text) <= 1, "{text} ran twice");
        }
    }
    daemon.kill();
}
