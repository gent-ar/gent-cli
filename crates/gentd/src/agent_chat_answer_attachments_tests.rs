use std::path::Path;

use gent_ports::{ConversationLinkLedger, Ledger};
use gent_protocol::{
    AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY, AGENT_CHAT_LINKED_PERMISSIONS_CAPABILITY,
    AGENT_CHAT_PERMISSIONS_CAPABILITY,
};
use gent_types::{ConversationActivityFact, ConversationLink};
use serde_json::{Value, json};

use super::*;
use crate::agent_chat_checkpoint_api::turn_diff::transport_tests::{connect, exchange};

#[path = "agent_chat_answer_attachments_test_support.rs"]
mod support;
use support::{ANSWERS, Desk, PNG, files};

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_names_where_its_files_were_saved_and_the_ledger_keeps_it_as_given() {
    let desk = Desk::new(AgentChatProvider::Codex);
    desk.upload("image", "sketch.png", "image/png", PNG);
    desk.upload("notes", "no\u{2028} tes.txt", "text/plain", b"wider");
    let request = desk.respond(
        json!({"answers": {"Which layout?": "Wide", "notes": ["see the file"]}}),
        json!([
            {"question": "Which layout?", "attachmentIds": ["image"]},
            {"question": "Anything else?", "attachmentIds": ["notes", "image"]}
        ]),
    );
    let mut client = connect(&desk.runtime, &ANSWERS).await;
    let first = exchange(&mut client, &request).await;
    assert_eq!(first["type"], "accepted", "{first}");
    assert_eq!(first["body"]["receipt"]["status"], "settled");
    assert_eq!(exchange(&mut client, &request).await, first);

    let written = desk.written.lock().unwrap().clone();
    assert_eq!(written.len(), 1);
    let answers = &written[0].2.as_ref().unwrap()["answers"];
    let place = |line: &str, name: &str| {
        let path = line
            .strip_prefix(&format!("Attached file: {name}, saved at "))
            .unwrap_or_else(|| panic!("{line}"));
        assert!(Path::new(path).starts_with(desk.folder.path()), "{path}");
        std::fs::read(path).unwrap()
    };
    let (choice, image) = answers["Which layout?"]
        .as_str()
        .unwrap()
        .split_once('\n')
        .unwrap();
    assert_eq!((choice, place(image, "sketch.png")), ("Wide", PNG.to_vec()));
    let notes = answers["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0], "see the file");
    assert_eq!(place(notes[1].as_str().unwrap(), "no__tes.txt"), b"wider");
    assert_eq!(place(notes[2].as_str().unwrap(), "sketch.png"), PNG);
    assert!(answers.get("Anything else?").is_none());

    let accepted = desk
        .ledger
        .find_event(&permission_decision_accepted_event_id(
            &desk.decision.binding,
        ))
        .unwrap()
        .unwrap();
    assert_eq!(accepted.payload, request["body"]["response"]);
    let facts = desk
        .ledger
        .read_conversation_activity_page("conversation", "run", 0, 64)
        .unwrap()
        .facts;
    let settled = facts
        .iter()
        .find(|fact| matches!(fact, ConversationActivityFact::DecisionSettled { .. }))
        .unwrap();
    assert_eq!(
        serde_json::to_value(settled).unwrap()["answerAttachments"][0],
        json!({"question": "Which layout?", "files": [{
            "attachmentId": "image", "displayName": "sketch.png",
            "mediaType": "image/png", "byteLen": PNG.len()
        }]})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn files_on_an_answer_need_the_permission_and_the_attachment_capability() {
    let desk = Desk::new(AgentChatProvider::Codex);
    desk.upload("image", "sketch.png", "image/png", PNG);
    let request = desk.respond(
        json!({"answers": {"Which layout?": "Wide"}}),
        json!([{"question": "Which layout?", "attachmentIds": ["image"]}]),
    );
    for missing in [
        vec![
            AGENT_CHAT_PERMISSIONS_CAPABILITY,
            AGENT_CHAT_LINKED_PERMISSIONS_CAPABILITY,
        ],
        vec![AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY],
    ] {
        let mut client = connect(&desk.runtime, &missing).await;
        let refused = exchange(&mut client, &request).await;
        assert_eq!(refused["body"]["code"], "invalidCommand", "{refused}");
    }
    assert!(desk.waiting() && desk.saved().is_empty());
    assert!(desk.written.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_delivered_leaves_the_question_open_for_the_same_answer() {
    let desk = Desk::new(AgentChatProvider::Codex);
    desk.upload("image", "sketch.png", "image/png", PNG);
    let answers = json!({"answers": {"Which layout?": "Wide"}});
    let on = |question: &str, id: &str| json!([{"question": question, "attachmentIds": [id]}]);
    let mut denied = desk.respond(answers.clone(), on("Which layout?", "image"));
    denied["body"]["response"]["response"] = json!("deny");
    let long = json!({"answers": {"Which layout?": "x".repeat(16 * 1024 - 60)}});
    let late = desk.respond(answers.clone(), on("Which layout?", "late"));
    let refusals = [
        (late.clone(), "answerAttachmentUnavailable"),
        (denied, "agentChatPermissionInputInvalid"),
        (
            desk.respond(answers.clone(), on("Which colour?", "image")),
            "agentChatPermissionInputInvalid",
        ),
        (
            desk.respond(answers.clone(), on("How many?", "image")),
            "agentChatPermissionInputInvalid",
        ),
        (
            desk.respond(Value::Null, on("Which layout?", "image")),
            "agentChatPermissionInputInvalid",
        ),
        (
            desk.respond(long, on("Which layout?", "image")),
            "agentChatPermissionInputInvalid",
        ),
    ];
    let mut client = connect(&desk.runtime, &ANSWERS).await;
    for (request, code) in refusals {
        let refused = exchange(&mut client, &request).await;
        assert_eq!(refused["body"]["code"], code, "{refused}");
        assert!(desk.waiting());
    }
    assert!(desk.written.lock().unwrap().is_empty());

    desk.upload("late", "late.txt", "text/plain", b"late");
    let away = desk.folder.path().with_extension("away");
    std::fs::rename(desk.folder.path(), &away).unwrap();
    let refused = exchange(&mut client, &late).await;
    std::fs::rename(&away, desk.folder.path()).unwrap();
    assert_eq!(refused["body"]["code"], "answerAttachmentNeedsWorkspace");
    assert!(desk.waiting());

    let accepted = exchange(&mut client, &late).await;
    assert_eq!(
        accepted["body"]["receipt"]["status"], "settled",
        "{accepted}"
    );
    assert_eq!(desk.written.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_childs_answer_saves_its_files_in_the_childs_folder_and_only_for_its_parent() {
    let desk = Desk::new(AgentChatProvider::Codex);
    desk.upload("image", "sketch.png", "image/png", PNG);
    let elsewhere = tempfile::tempdir().unwrap();
    desk.ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("parent-receipt".into()),
                idempotency_key: "parent-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("parent".into()),
                run_id: AgentChatRunId("parent-run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "parent-workspace".into(),
                canonical_path: elsewhere.path().to_str().unwrap().into(),
            },
        )
        .unwrap();
    let link = ConversationLink {
        parent_conversation_id: "parent".into(),
        child_conversation_id: "conversation".into(),
        label: "worker".into(),
        created_run_id: "parent-run".into(),
        created_turn_id: "links:parent".into(),
        created_at_unix_seconds: 1,
    };
    desk.ledger
        .record_conversation_link(&link, &[], "link")
        .unwrap();
    let linked = |parent: &str| {
        let mut request = desk.respond(
            json!({"answers": {}}),
            json!([{"question": "Which layout?", "attachmentIds": ["image"]}]),
        );
        request["type"] = json!("respondLinked");
        request["body"]["parentConversationId"] = json!(parent);
        request
    };
    let mut client = connect(&desk.runtime, &ANSWERS).await;
    let refused = exchange(&mut client, &linked("stranger")).await;
    assert_eq!(refused["body"]["code"], "agentChatPermissionNotLinked");
    assert!(desk.waiting() && desk.saved().is_empty());

    let accepted = exchange(&mut client, &linked("parent")).await;
    assert_eq!(accepted["body"]["decisionId"], "request", "{accepted}");
    assert_eq!(desk.saved().len(), 1);
    assert!(files(elsewhere.path()).is_empty());
    let written = desk.written.lock().unwrap();
    let answer = &written[0].2.as_ref().unwrap()["answers"]["Which layout?"];
    assert!(answer.as_str().unwrap().starts_with("Attached file: "));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_model_takes_no_files_with_its_decision() {
    let desk = Desk::new(AgentChatProvider::Claurst);
    desk.upload("image", "sketch.png", "image/png", PNG);
    let request = desk.respond(
        Value::Null,
        json!([{"question": "Which layout?", "attachmentIds": ["image"]}]),
    );
    let mut client = connect(&desk.runtime, &ANSWERS).await;
    let refused = exchange(&mut client, &request).await;
    assert_eq!(refused["body"]["code"], "agentChatPermissionRejected");
    assert!(desk.waiting() && desk.saved().is_empty());
}
