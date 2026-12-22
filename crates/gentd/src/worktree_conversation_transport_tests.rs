use gent_protocol::{
    AGENT_CHAT_INTENTS_CAPABILITY, AGENT_CHAT_PROJECTION_CAPABILITY, AgentChatIntentFrame,
    AgentChatProjectionFrame, Hello, WORKSPACE_GIT_CAPABILITY, WireFrame, WorkspaceGitFrame,
    read_frame, read_json_frame, write_frame, write_json_frame,
};
use gent_runtime::catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId,
    AgentChatSelection, CapabilitySet, PROTOCOL_MAX, PROTOCOL_MIN, ReceiptId,
    WorkspaceGitOperation,
};
use serde::Serialize;
use serde_json::Value;
use tokio::io::{DuplexStream, duplex};

use crate::{CompatibilityAssessment, RuntimeFacade, build_runtime, workspace_git_api::tests::git};

async fn connect(runtime: &RuntimeFacade) -> DuplexStream {
    let (mut client, server) = duplex(1024 * 1024);
    tokio::spawn(crate::transport::serve_connection(server, runtime.clone()));
    write_frame(
        &mut client,
        &WireFrame::Hello(Hello {
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: CapabilitySet(
                [
                    AGENT_CHAT_INTENTS_CAPABILITY,
                    AGENT_CHAT_PROJECTION_CAPABILITY,
                    WORKSPACE_GIT_CAPABILITY,
                ]
                .map(str::to_owned)
                .to_vec(),
            ),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_frame(&mut client).await.unwrap(),
        WireFrame::Negotiated(_)
    ));
    client
}

async fn exchange(client: &mut DuplexStream, request: &impl Serialize) -> Value {
    write_json_frame(client, request).await.unwrap();
    read_json_frame(client).await.unwrap()
}

fn create(workspace_path: &str, branch: &str) -> AgentChatIntentFrame {
    AgentChatIntentFrame::CreateWorktreeConversation {
        account_id: None,
        request_id: AgentChatRequestId("create".into()),
        receipt_id: ReceiptId(format!("create:{branch}")),
        workspace_path: workspace_path.into(),
        branch: branch.into(),
        selection: AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "haiku".into(),
            effort: AgentChatEffort::Low,
            mode: AgentChatMode::Ask,
        },
    }
}

fn runtime(data: &std::path::Path) -> RuntimeFacade {
    build_runtime(
        data,
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatProjection,
            RuntimeCapabilityFeature::WorkspaceGit,
        ]),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_conversation_runs_on_its_branch_and_refuses_to_run_once_it_is_gone() {
    let data = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let repository = parent.path().join("my repo");
    std::fs::create_dir(&repository).unwrap();
    git(&repository, &["init", "--quiet", "--initial-branch=main"]);
    git(&repository, &["config", "user.email", "test@example.com"]);
    git(&repository, &["config", "user.name", "Test"]);
    std::fs::write(repository.join("a.txt"), "one\n").unwrap();
    git(&repository, &["add", "a.txt"]);
    git(&repository, &["commit", "--quiet", "-m", "first"]);
    let workspace = repository.display().to_string();
    let runtime = runtime(data.path());
    let mut client = connect(&runtime).await;

    let created = exchange(&mut client, &create(&workspace, "feature/caf\u{e9}")).await;
    assert_eq!(created["type"], "created", "{created}");
    let conversation_id = created["body"]["conversationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let expected = gent_git::native(parent.path())
        .join(".gent-worktrees")
        .join("my repo")
        .join("feature-caf\u{e9}");
    assert!(expected.is_dir());

    let snapshot = exchange(
        &mut client,
        &AgentChatProjectionFrame::ConversationSnapshotRequest {
            request_id: "snapshot".into(),
            conversation_id: conversation_id.clone(),
            transcript_limit: 10,
            activity_limit: 10,
        },
    )
    .await;
    let summary = &snapshot["body"]["snapshot"]["conversation"]["summary"];
    assert_eq!(
        summary["worktree"]["branch"], "feature/caf\u{e9}",
        "{snapshot}"
    );
    assert_eq!(
        summary["worktree"]["path"],
        expected.display().to_string(),
        "{snapshot}"
    );
    assert!(
        summary["workspacePath"]
            .as_str()
            .unwrap()
            .ends_with("my repo")
    );

    let status = exchange(
        &mut client,
        &WorkspaceGitFrame::GitRequest {
            request_id: "status".into(),
            directory: expected.display().to_string(),
            operation: WorkspaceGitOperation::Status,
        },
    )
    .await;
    assert_eq!(
        status["body"]["result"]["status"]["branch"],
        "feature/caf\u{e9}"
    );

    let duplicate = exchange(&mut client, &create(&workspace, "feature/caf\u{e9}")).await;
    assert_eq!(
        duplicate["body"]["conversationId"],
        conversation_id.as_str()
    );
    let invalid = exchange(&mut client, &create(&workspace, "bad branch")).await;
    assert_eq!(invalid["body"]["code"], "invalidRequest", "{invalid}");

    std::fs::remove_dir_all(&expected).unwrap();
    let send = exchange(
        &mut client,
        &AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("send".into()),
            receipt_id: ReceiptId("send".into()),
            conversation_id: AgentChatConversationId(conversation_id),
            text: "hello".into(),
            attachment_ids: Vec::new(),
        },
    )
    .await;
    assert_eq!(send["type"], "error");
    assert_eq!(send["body"]["code"], "worktreeUnavailable", "{send}");
    assert_eq!(
        send["body"]["workspace"]["path"],
        expected.display().to_string()
    );
    let recreated = exchange(&mut client, &create(&workspace, "feature/caf\u{e9}")).await;
    assert_eq!(recreated["type"], "created", "{recreated}");
    assert!(expected.join("a.txt").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_conversation_outside_a_repository_is_a_typed_rejection() {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    let mut client = connect(&runtime).await;
    let rejected = exchange(
        &mut client,
        &create(&folder.path().display().to_string(), "feature"),
    )
    .await;
    assert_eq!(rejected["type"], "error");
    assert_eq!(rejected["body"]["code"], "notRepository", "{rejected}");
}
