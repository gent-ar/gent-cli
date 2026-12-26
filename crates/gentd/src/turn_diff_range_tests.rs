use std::{collections::BTreeMap, fs, path::Path};

use gent_git::MAX_DIFF_BYTES;
use gent_ports::AgentChatProjectionLedger;
use gent_protocol::{AGENT_CHAT_TURN_DIFF_CAPABILITY, AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY};
use gent_store::SqliteLedger;
use gent_types::{AgentChatConversationId, AgentChatPromptDisposition, AgentChatPromptSaved};
use serde_json::{Value, json};

use super::transport_tests::{connect, exchange, runtime};
use crate::agent_chat_checkpoint_api::capture::support::{
    conversation, finish, git, prompt, repository, turn,
};

type Counts = BTreeMap<String, (u64, u64)>;

fn shell_turn(
    ledger: &SqliteLedger,
    chat: &AgentChatConversationId,
    key: &str,
    workspace: &Path,
    shell: impl FnOnce(&Path),
) -> AgentChatPromptSaved {
    let saved = prompt(ledger, chat, key, AgentChatPromptDisposition::Send);
    shell(workspace);
    finish(ledger, &saved, workspace);
    saved
}

fn reported(ledger: &SqliteLedger, chat: &AgentChatConversationId, turn_id: &str) -> Counts {
    ledger
        .agent_chat_projection_page(chat, 0, 64)
        .unwrap()
        .events
        .into_iter()
        .map(|event| event.payload["activity"].clone())
        .find(|activity| activity["type"] == "workspaceChanges" && activity["turnId"] == turn_id)
        .unwrap()["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_owned(),
                (
                    file["added"].as_u64().unwrap(),
                    file["removed"].as_u64().unwrap(),
                ),
            )
        })
        .collect()
}

fn counted(text: &str) -> Counts {
    let mut counts = Counts::new();
    let mut file = String::new();
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            file = header.split_once(" b/").unwrap().1.to_owned();
            counts.entry(file.clone()).or_default();
        } else if !line.starts_with("+++ ") && !line.starts_with("--- ") {
            match line.chars().next() {
                Some('+') => counts.get_mut(&file).unwrap().0 += 1,
                Some('-') => counts.get_mut(&file).unwrap().1 += 1,
                _ => {}
            }
        }
    }
    counts
}

fn lines(each: impl Iterator<Item = String>) -> String {
    each.collect::<Vec<_>>().join("\n") + "\n"
}

fn read(chat: &AgentChatConversationId, turn_id: &str, range: Value) -> Value {
    let mut body = json!({"requestId": "range-1", "conversationId": chat.0, "turnId": turn_id});
    body.as_object_mut()
        .unwrap()
        .extend(range.as_object().unwrap().clone());
    json!({"type": "readTurnDiff", "body": body})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_conversation_range_answers_the_reported_files_with_their_own_counts() {
    let data = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    let rider = lines((1..=33).map(|line| format!("line {line}")));
    fs::write(root.join("rider.ts"), rider).unwrap();
    git(&root, &["add", "rider.ts"]);
    git(&root, &["commit", "--quiet", "-m", "rider"]);
    let runtime = runtime(data.path());
    let ledger = SqliteLedger::open(data.path().join("gent.db")).unwrap();
    let chat = conversation(&ledger, "range", &root);
    let head = ledger.agent_chat_projection_head().unwrap();
    shell_turn(&ledger, &chat, "one", &root, |root| {
        fs::write(root.join("created.txt"), "one\ntwo\n").unwrap();
    });
    let two = shell_turn(&ledger, &chat, "two", &root, |root| {
        git(root, &["rm", "--quiet", "rider.ts"]);
        fs::write(root.join("main.rs"), "fn main() {\n    run();\n}\n").unwrap();
    });
    crate::workspace_changes_recorder::record_after(&ledger, head).unwrap();
    let turn_id = two.message.turn_id.as_str();
    let reported = reported(&ledger, &chat, turn_id);
    assert_eq!(reported["rider.ts"], (0, 33));
    assert!(reported.contains_key("created.txt"), "{reported:?}");

    let mut client = connect(
        &runtime,
        &[
            AGENT_CHAT_TURN_DIFF_CAPABILITY,
            AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY,
        ],
    )
    .await;
    let whole = read(&chat, turn_id, json!({"from": "conversationStart"}));
    let reply = exchange(&mut client, &whole).await;
    assert_eq!(reply["type"], "turnDiff", "{reply}");
    assert_eq!(reply["body"]["truncated"], false);
    assert_eq!(counted(reply["body"]["text"].as_str().unwrap()), reported);

    let only = read(
        &chat,
        turn_id,
        json!({"from": "conversationStart", "path": "rider.ts"}),
    );
    let reply = exchange(&mut client, &only).await;
    assert_eq!(
        counted(reply["body"]["text"].as_str().unwrap()),
        Counts::from([("rider.ts".to_owned(), (0, 33))])
    );

    for (range, code) in [
        (
            json!({"from": "conversationStart", "path": "notes.txt"}),
            "turnDiffPathNotChanged",
        ),
        (json!({"path": "created.txt"}), "turnDiffPathNotChanged"),
    ] {
        let refused = exchange(&mut client, &read(&chat, turn_id, range)).await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["body"]["code"], code);
    }
    let outside_git = tempfile::tempdir().unwrap();
    let folder = outside_git.path();
    let unrecorded = conversation(&ledger, "unrecorded", folder);
    let plain = turn(
        &ledger,
        &unrecorded,
        "plain",
        folder,
        "plain.txt",
        "plain\n",
    );
    let refused = exchange(
        &mut client,
        &read(
            &unrecorded,
            &plain.message.turn_id,
            json!({"from": "conversationStart"}),
        ),
    )
    .await;
    assert_eq!(refused["body"]["code"], "turnDiffUnavailable", "{refused}");

    let mut older = connect(&runtime, &[AGENT_CHAT_TURN_DIFF_CAPABILITY]).await;
    let refused = exchange(&mut older, &whole).await;
    assert_eq!(refused["body"]["code"], "invalidCommand", "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_range_diff_larger_than_the_limit_is_cut_and_says_so() {
    let data = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    let runtime = runtime(data.path());
    let ledger = SqliteLedger::open(data.path().join("gent.db")).unwrap();
    let chat = conversation(&ledger, "large", &root);
    let large = shell_turn(&ledger, &chat, "large", &root, |root| {
        let text = lines((0..MAX_DIFF_BYTES / 16).map(|line| format!("row {line:>11}")));
        fs::write(root.join("large.txt"), text).unwrap();
        fs::write(root.join("small.txt"), "small\n").unwrap();
    });

    let mut client = connect(&runtime, &[AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY]).await;
    let reply = exchange(
        &mut client,
        &read(
            &chat,
            &large.message.turn_id,
            json!({"from": "conversationStart", "path": "large.txt"}),
        ),
    )
    .await;
    assert_eq!(reply["type"], "turnDiff", "{reply}");
    assert_eq!(reply["body"]["truncated"], true);
    let text = reply["body"]["text"].as_str().unwrap();
    assert_eq!(text.len(), MAX_DIFF_BYTES);
    assert!(text.contains("+row") && !text.contains("small.txt"));
}
