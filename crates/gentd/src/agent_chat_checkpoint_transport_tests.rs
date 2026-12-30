use std::process::Command;

use gent_protocol::{AgentChatCheckpointFrame, AgentChatIntentFrame, WireFrame};
use gent_runtime::catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatProvider, AgentChatRequestId, AgentChatSelection, ReceiptId,
};

use crate::{agent_chat_checkpoint_api::capture::LaunchCheckpoints, api::RuntimeApi};

fn git(directory: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args([
                "-c",
                "user.name=Gent",
                "-c",
                "user.email=gent@example.invalid"
            ])
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap()
            .success()
    );
}

async fn exchange(
    runtime: &crate::runtime_facade::RuntimeFacade,
    frame: &AgentChatCheckpointFrame,
) -> serde_json::Value {
    let (mut writer, mut reader) = tokio::io::duplex(64 * 1024);
    assert!(
        super::dispatch(
            &mut writer,
            runtime,
            &runtime.capabilities().unwrap(),
            &serde_json::to_value(frame).unwrap(),
        )
        .await
        .unwrap()
    );
    gent_protocol::read_json_frame::<_, serde_json::Value>(&mut reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_launching_prompt_checkpoints_the_workspace_and_restore_waits_for_the_turn() {
    let data = tempfile::tempdir().unwrap();
    let repository = tempfile::tempdir().unwrap();
    let workspace = repository.path().canonicalize().unwrap();
    git(&workspace, &["init", "--quiet"]);
    std::fs::write(workspace.join("main.rs"), "fn main() {}\n").unwrap();
    let runtime = crate::build_runtime(
        data.path(),
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatProjection,
        ]),
        crate::CompatibilityAssessment::default(),
    )
    .unwrap();
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("conversation-1".into()),
            workspace_path: workspace.display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            }),
            receipt_id: ReceiptId("receipt-1".into()),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id, ..
        },
    ] = created.as_slice()
    else {
        panic!("expected a created conversation");
    };
    let conversation_id: AgentChatConversationId = conversation_id.clone();
    let accepted = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("prompt-1".into()),
            receipt_id: ReceiptId("prompt-receipt-1".into()),
            conversation_id: conversation_id.clone(),
            text: "edit main.rs".into(),
            attachment_ids: vec![],
        })
        .unwrap();

    let [AgentChatIntentFrame::Accepted { message_id, .. }] = accepted.as_slice() else {
        panic!("expected an accepted prompt");
    };
    let ledger = SqliteLedger::open(data.path().join("gent.db")).unwrap();
    LaunchCheckpoints::observer(ledger).launching(message_id);

    let listed = exchange(
        &runtime,
        &AgentChatCheckpointFrame::ListCheckpoints {
            request_id: "list-1".into(),
            conversation_id: conversation_id.0.clone(),
        },
    )
    .await;
    let checkpoints = &listed["body"]["checkpoints"];
    assert_eq!(checkpoints.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(
        checkpoints[0]["boundary"],
        serde_json::to_value(AgentChatCheckpointBoundary::TurnStart).unwrap()
    );
    assert_eq!(checkpoints[0]["filesAvailable"], true);
    assert_eq!(checkpoints[0]["messageOrdinal"], 0);

    let checkpoint_id = checkpoints[0]["checkpointId"].as_str().unwrap().to_owned();
    let refused = exchange(
        &runtime,
        &AgentChatCheckpointFrame::RestoreCheckpoint {
            request_id: "restore-1".into(),
            receipt_id: "restore-receipt-1".into(),
            conversation_id: conversation_id.0.clone(),
            checkpoint_id: checkpoint_id.clone(),
            restore_files: true,
            restore_files_confirmation: Some(checkpoint_id),
        },
    )
    .await;
    let WireFrame::Error { code, .. } = serde_json::from_value(refused.clone()).unwrap() else {
        panic!("expected a typed refusal, got {refused}");
    };
    assert_eq!(code, "checkpointRestoreBlockedByActiveTurn");
}
