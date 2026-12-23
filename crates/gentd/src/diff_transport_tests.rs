use std::path::Path;

use gent_protocol::{
    AGENT_CHAT_CHECKPOINT_CAPABILITY, AGENT_CHAT_INTENTS_CAPABILITY,
    AGENT_CHAT_TURN_DIFF_CAPABILITY, Hello, WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY,
    WORKSPACE_GIT_CAPABILITY, WireFrame, read_frame, read_json_frame, write_frame,
    write_json_frame,
};
use gent_runtime::catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
use gent_store::SqliteLedger;
use gent_types::{CapabilitySet, PROTOCOL_MAX, PROTOCOL_MIN};
use serde_json::{Value, json};
use tokio::io::{DuplexStream, duplex};

use crate::{
    CompatibilityAssessment, RuntimeFacade,
    agent_chat_checkpoint_api::capture::support::{admit, conversation, git, repository, turn},
    build_runtime,
};

pub(crate) async fn connect(runtime: &RuntimeFacade, capabilities: &[&str]) -> DuplexStream {
    let (mut client, server) = duplex(1024 * 1024);
    tokio::spawn(crate::transport::serve_connection(server, runtime.clone()));
    let mut capabilities = CapabilitySet(capabilities.iter().map(ToString::to_string).collect());
    capabilities.0.sort();
    write_frame(
        &mut client,
        &WireFrame::Hello(Hello {
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: capabilities.clone(),
        }),
    )
    .await
    .unwrap();
    let WireFrame::Negotiated(negotiated) = read_frame(&mut client).await.unwrap() else {
        panic!("expected a negotiation");
    };
    assert_eq!(negotiated.capabilities, capabilities);
    client
}

pub(crate) async fn exchange(client: &mut DuplexStream, request: &Value) -> Value {
    write_json_frame(client, request).await.unwrap();
    read_json_frame(client).await.unwrap()
}

pub(crate) fn runtime(data: &Path) -> RuntimeFacade {
    build_runtime(
        data,
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::WorkspaceGit,
        ]),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

fn read_turn(conversation_id: &str, turn_id: &str) -> Value {
    json!({"type": "readTurnDiff", "body": {
        "requestId": "diff-1", "conversationId": conversation_id, "turnId": turn_id
    }})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_turn_answers_what_changed_during_it_and_an_open_one_does_not() {
    let data = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    let runtime = runtime(data.path());
    let ledger = SqliteLedger::open(data.path().join("gent.db")).unwrap();
    let chat = conversation(&ledger, "diff", &root);
    std::fs::write(root.join("before.txt"), "not of this turn\n").unwrap();
    let first = turn(&ledger, &chat, "one", &root, "created.txt", "first\n");
    let second = turn(&ledger, &chat, "two", &root, "created.txt", "second\n");
    let open = admit(&ledger, &chat);
    let index = std::fs::read(root.join(".git/index")).unwrap();
    let references = git(&root, &["for-each-ref"]);

    let request = read_turn(&chat.0, &first.message.turn_id);
    let negotiated = CapabilitySet(vec![AGENT_CHAT_TURN_DIFF_CAPABILITY.into()]);
    let mut stream = duplex(1024 * 1024).0;
    let reading = crate::agent_chat_checkpoint_transport::dispatch(
        &mut stream,
        &runtime,
        &negotiated,
        &request,
    );
    tokio::select! {
        biased;
        _ = reading => panic!("the diff was read on the connection's own thread"),
        () = std::future::ready(()) => {}
    }

    let mut client = connect(&runtime, &[AGENT_CHAT_TURN_DIFF_CAPABILITY]).await;
    let reply = exchange(&mut client, &request).await;
    assert_eq!(reply["type"], "turnDiff", "{reply}");
    let body = &reply["body"];
    assert_eq!(
        (&body["requestId"], &body["conversationId"], &body["turnId"]),
        (
            &json!("diff-1"),
            &json!(chat.0),
            &json!(first.message.turn_id)
        )
    );
    assert_eq!(body["truncated"], false);
    let text = body["text"].as_str().unwrap();
    assert!(
        text.contains("+first") && !text.contains("not of this turn"),
        "{text}"
    );
    let reply = exchange(&mut client, &read_turn(&chat.0, &second.message.turn_id)).await;
    let text = reply["body"]["text"].as_str().unwrap();
    assert!(text.contains("-first\n+second"), "{text}");

    for (conversation_id, turn_id) in [
        (chat.0.as_str(), open.message.turn_id.as_str()),
        (chat.0.as_str(), "unknown"),
        ("another", first.message.turn_id.as_str()),
    ] {
        let refused = exchange(&mut client, &read_turn(conversation_id, turn_id)).await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["body"]["code"], "turnDiffUnavailable");
    }
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git(&root, &["for-each-ref"]), references);

    let mut older = connect(
        &runtime,
        &[
            AGENT_CHAT_INTENTS_CAPABILITY,
            AGENT_CHAT_CHECKPOINT_CAPABILITY,
        ],
    )
    .await;
    let refused = exchange(&mut older, &read_turn(&chat.0, &first.message.turn_id)).await;
    assert_eq!(refused["body"]["code"], "invalidCommand");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_diff_needs_workspace_git_and_its_own_capability() {
    let data = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    git(&root, &["branch", "-M", "main"]);
    git(&root, &["switch", "--quiet", "-c", "feature-x"]);
    std::fs::write(root.join("new.txt"), "fresh\n").unwrap();
    let runtime = runtime(data.path());
    let request = |operation: Value| {
        json!({"type": "gitRequest", "body": {
            "requestId": "git-1", "directory": root.display().to_string(), "operation": operation
        }})
    };
    let compare = request(json!({"kind": "diff", "scope": "branch", "includeUncommitted": true}));

    let mut client = connect(
        &runtime,
        &[
            WORKSPACE_GIT_CAPABILITY,
            WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY,
        ],
    )
    .await;
    let reply = exchange(&mut client, &compare).await;
    assert_eq!(reply["type"], "gitReply", "{reply}");
    let result = &reply["body"]["result"];
    assert_eq!(
        (&result["kind"], &result["base"], &result["truncated"]),
        (&json!("branchDiff"), &json!("main"), &json!(false))
    );
    assert_eq!(
        result["mergeBase"].as_str().unwrap(),
        git(&root, &["rev-parse", "main"]).trim()
    );
    assert!(result["text"].as_str().unwrap().contains("+fresh"));
    let refused = exchange(
        &mut client,
        &request(json!({"kind": "diff", "scope": "branch", "base": "feature-x"})),
    )
    .await;
    assert_eq!(refused["type"], "gitFailed", "{refused}");
    assert_eq!(refused["body"]["code"], "noBaseBranch");

    for partial in [
        WORKSPACE_GIT_CAPABILITY,
        WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY,
    ] {
        let mut older = connect(&runtime, &[partial]).await;
        let refused = exchange(&mut older, &compare).await;
        assert_eq!(refused["body"]["code"], "invalidCommand", "{partial}");
    }
}
