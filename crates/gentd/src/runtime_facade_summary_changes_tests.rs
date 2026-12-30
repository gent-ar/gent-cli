use gent_ports::{
    AgentChatReadLedger, ConversationArtifactLedger, Ledger, NormalizedSessionBatchLedger,
    PendingPermissionLedger, RunLease,
};
use gent_protocol::{
    AGENT_CHAT_PROJECTION_CAPABILITY, AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY,
    AgentChatConversationFrame, AgentChatIntentFrame, AgentChatProjectionDelta,
    AgentChatProjectionFrame, AgentChatRename, ProjectionCursor,
};
use gent_runtime::catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
use gent_types::{
    AgentChatConversationConfigRecord, AgentChatConversationId, AgentChatDecisionId,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelection, CapabilitySet, ConversationArtifact, ConversationArtifactKind,
    ConversationArtifactStatus, DurableTurnPhase, PermissionCategory, PermissionDecisionBinding,
    PermissionDecisionRequest, PermissionRequest, PermissionRequestDigest, ReceiptId,
};

use crate::{
    CompatibilityAssessment, agent_chat_projection_transport::Follow, api::RuntimeApi,
    build_runtime, runtime_facade::RuntimeFacade,
};

fn runtime(directory: &std::path::Path) -> RuntimeFacade {
    build_runtime(
        directory,
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatProjection,
            RuntimeCapabilityFeature::TurnFollow,
        ]),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

fn conversation(
    runtime: &RuntimeFacade,
    key: &str,
    workspace: &std::path::Path,
) -> AgentChatConversationId {
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId(format!("create-{key}")),
            receipt_id: ReceiptId(format!("receipt-create-{key}")),
            workspace_path: workspace.display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "haiku".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            }),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id, ..
        },
    ] = created.as_slice()
    else {
        panic!("conversation creation must return its identity");
    };
    conversation_id.clone()
}

fn rename(
    runtime: &RuntimeFacade,
    id: &AgentChatConversationId,
    receipt: &str,
    title: Option<&str>,
) {
    runtime
        .agent_chat_intent(AgentChatIntentFrame::RenameConversation(AgentChatRename {
            request_id: AgentChatRequestId(format!("request-{receipt}")),
            receipt_id: ReceiptId(receipt.into()),
            conversation_id: id.clone(),
            title: title.map(str::to_owned),
        }))
        .unwrap();
}

async fn next_summary(reader: &mut tokio::io::DuplexStream) -> (String, Option<String>) {
    let frame: AgentChatProjectionFrame = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        gent_protocol::read_json_frame(reader),
    )
    .await
    .expect("the summary change must be pushed without polling")
    .unwrap();
    let AgentChatProjectionFrame::Delta {
        request_id,
        delta: AgentChatProjectionDelta::Summary { summary, .. },
    } = frame
    else {
        panic!("a summary follower receives only summary deltas: {frame:?}");
    };
    assert_eq!(request_id, "summaries");
    (summary.conversation_id, summary.title)
}

#[tokio::test]
async fn a_title_change_of_any_unfollowed_conversation_reaches_the_summary_follower() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let first = conversation(&runtime, "first", directory.path());
    let second = conversation(&runtime, "second", directory.path());
    let start = runtime
        .agent_chat_summary_changes(0)
        .unwrap()
        .through_cursor;
    let capabilities = CapabilitySet(vec![
        AGENT_CHAT_PROJECTION_CAPABILITY.into(),
        AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY.into(),
    ]);
    let request = serde_json::to_value(AgentChatProjectionFrame::FollowSummaries {
        request_id: "summaries".into(),
        after_cursor: ProjectionCursor { value: start },
    })
    .unwrap();
    let follow = Follow::requested(&capabilities, &request).unwrap();
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let serving = tokio::spawn(follow.serve(server, runtime.clone()));

    rename(
        &runtime,
        &second,
        "rename-second",
        Some("Chosen by another client"),
    );
    assert_eq!(
        next_summary(&mut client).await,
        (second.0.clone(), Some("Chosen by another client".into()))
    );

    rename(&runtime, &second, "clear-second", None);
    assert_eq!(next_summary(&mut client).await, (second.0.clone(), None));

    runtime
        .transcript_import_ledger
        .create_conversation_artifact(&ConversationArtifact {
            artifact_id: "generated-title".into(),
            conversation_id: first.0.clone(),
            kind: ConversationArtifactKind::Title,
            source_turn_ids: Vec::new(),
            provider: "claude".into(),
            model_version: "haiku".into(),
            input_digest: "digest".into(),
            status: ConversationArtifactStatus::Completed,
            text: Some("Reply with OK".into()),
            supersedes_artifact_id: None,
        })
        .unwrap();
    assert_eq!(
        next_summary(&mut client).await,
        (first.0.clone(), Some("Reply with OK".into()))
    );
    drop(client);
    serving.await.unwrap().unwrap();
}

#[test]
fn streamed_text_never_wakes_the_summary_follower_and_a_summary_change_does() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let chat = follow_fanout::live_chat(&runtime, 0, directory.path());
    let through = runtime
        .agent_chat_summary_changes(0)
        .unwrap()
        .through_cursor;
    let mut wakes = runtime.ledger_wakes(gent_store::LedgerWake::Summaries);
    for piece in 0..50 {
        follow_fanout::say(&runtime, &chat, &piece.to_string());
    }
    assert!(!wakes.has_changed().unwrap());

    rename(&runtime, &chat.id, "rename-live", Some("Renamed"));
    assert!(wakes.has_changed().unwrap());
    wakes.borrow_and_update();
    let changes = runtime.agent_chat_summary_changes(through).unwrap();
    let [AgentChatProjectionDelta::Summary { summary, .. }] = changes.deltas.as_slice() else {
        panic!("one summary changed: {:?}", changes.deltas);
    };
    assert_eq!(summary.conversation_id, chat.id.0);
    assert_eq!(summary.title.as_deref(), Some("Renamed"));
}

#[test]
fn a_turn_no_client_follows_reaches_the_summary_as_running_then_waiting_then_idle() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let ledger = &runtime.transcript_import_ledger;
    let id = conversation(&runtime, "unfollowed", directory.path());
    let epoch = ledger.host_ingress().unwrap().epoch;
    let changed = |after: u64| {
        let changes = runtime.agent_chat_summary_changes(after).unwrap();
        let [delta] = changes.deltas.as_slice() else {
            panic!("one conversation changed: {:?}", changes.deltas);
        };
        let wire = serde_json::to_value(delta).unwrap();
        assert_eq!(wire["type"], "summary");
        let cursor = wire["body"]["cursor"]["value"].as_u64().unwrap();
        assert!(cursor > after && cursor <= changes.through_cursor);
        assert_eq!(wire["body"]["summary"]["conversationId"], id.0);
        (changes.through_cursor, wire["body"].clone())
    };
    let run_id = ledger.read_agent_chat_detail(&id.0).unwrap().current_run_id;
    ledger
        .claim_run_lease(&RunLease {
            run_id: run_id.clone(),
            coordinator_id: "daemon".into(),
            host_epoch: epoch,
        })
        .unwrap();
    let turn_id = ledger.start_provider_turn(&id.0, &run_id, epoch).unwrap();
    let live =
        |state: &str| serde_json::json!({"runId": run_id, "turnId": turn_id, "state": state});
    let (cursor, body) = changed(0);
    assert_eq!(body["runId"], run_id);
    assert_eq!(body["summary"]["liveTurn"], live("running"));

    ledger
        .save_pending_permission(&PermissionDecisionRequest {
            binding: PermissionDecisionBinding {
                decision_id: AgentChatDecisionId("question".into()),
                request_idempotency_key: "question".into(),
                conversation_id: id.clone(),
                run_id: AgentChatRunId(run_id.clone()),
                turn_id: turn_id.clone(),
                policy_id: "policy".into(),
                policy_revision: 1,
                host_epoch: epoch,
                request_digest_sha256: PermissionRequestDigest("a".repeat(64)),
            },
            request: PermissionRequest {
                tool_name: "AskUserQuestion".into(),
                category: PermissionCategory::Command,
                input: None,
                child_id: None,
            },
        })
        .unwrap();
    let (cursor, body) = changed(cursor);
    assert_eq!(body["summary"]["liveTurn"], live("waitingQuestion"));

    ledger
        .settle_provider_turn(&turn_id, epoch, DurableTurnPhase::Interrupted)
        .unwrap();
    let (_, body) = changed(cursor);
    assert_eq!(body["summary"]["liveTurn"], serde_json::Value::Null);
}

#[test]
fn an_archived_conversation_is_never_reported_as_a_summary_change() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let kept = conversation(&runtime, "kept", directory.path());
    let archived = conversation(&runtime, "archived", directory.path());
    rename(&runtime, &archived, "rename-archived", Some("Gone"));
    runtime
        .agent_chat_intent(AgentChatIntentFrame::ArchiveConversation {
            request_id: AgentChatRequestId("archive".into()),
            receipt_id: ReceiptId("receipt-archive".into()),
            conversation_id: archived,
        })
        .unwrap();
    rename(&runtime, &kept, "rename-kept", Some("Kept"));

    let reported = runtime
        .agent_chat_summary_changes(0)
        .unwrap()
        .deltas
        .into_iter()
        .map(|delta| match delta {
            AgentChatProjectionDelta::Summary { summary, .. } => {
                (summary.conversation_id, summary.title)
            }
            other => panic!("only summaries are reported: {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(reported, vec![(kept.0, Some("Kept".into()))]);
}

#[test]
fn a_summary_lists_only_the_mcp_servers_the_conversations_next_run_gets() {
    let directory = tempfile::tempdir().unwrap();
    let mut runtime = runtime(directory.path());
    runtime.mcp_server_names = vec!["gent-browser".into(), "gent-canvas".into()];
    let browserless = conversation(&runtime, "browserless", directory.path());
    let untouched = conversation(&runtime, "untouched", directory.path());
    runtime
        .coordinator
        .save_conversation_config(&AgentChatConversationConfigRecord {
            conversation_id: browserless.clone(),
            revision: 1,
            system_prompt: None,
            append_system_prompt: false,
            max_turns: None,
            thinking_enabled: None,
            disallowed_tools: vec!["mcp__gent-browser__*".into()],
            containment: gent_types::Containment::Unsandboxed,
        })
        .unwrap();
    let servers = |id: &AgentChatConversationId| {
        let AgentChatConversationFrame::Summary(summary) = runtime
            .agent_chat_conversation(AgentChatConversationFrame::SummaryRequest {
                conversation_id: id.0.clone(),
            })
            .unwrap()
        else {
            panic!("a summary request returns a summary");
        };
        (summary.mcp_server_names, summary.mcp_server_count)
    };
    assert_eq!(servers(&browserless), (vec!["gent-canvas".into()], 1));
    assert_eq!(
        servers(&untouched),
        (vec!["gent-browser".into(), "gent-canvas".into()], 2)
    );
}

#[path = "runtime_facade_follow_fanout_tests.rs"]
mod follow_fanout;
