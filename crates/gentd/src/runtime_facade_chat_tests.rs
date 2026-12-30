//! Integration checks for durable-chat read composition, separate from observer tests.

use gent_protocol::{
    AGENT_CHAT_CONVERSATIONS_CAPABILITY, AGENT_CHAT_TRANSCRIPT_CAPABILITY,
    AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY, AgentChatConversationFrame, AgentChatIntentFrame,
    AgentChatTranscriptFrame, HistoricalTranscriptEntry, ORCHESTRATION_CAPABILITY,
    PROVIDER_READINESS_CAPABILITY, REVIEWED_PLAN_CAPABILITY,
};
use gent_runtime::catalog::{
    RuntimeCapabilityFeature, RuntimeCapabilityProfile, declared_capabilities_with_profiles,
    validate_observed_capabilities,
};
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId, AgentChatSelection,
    ContextPolicy, NormalizedTranscriptKind, ReceiptId,
};

use crate::{CompatibilityAssessment, api::RuntimeApi, build_runtime};

#[test]
fn durable_chat_authority_advertises_and_serves_only_normalized_read_models() {
    let directory = tempfile::tempdir().unwrap();
    let profile = RuntimeCapabilityProfile::new([RuntimeCapabilityFeature::AgentChat]);
    let capabilities = crate::transport::observed_capabilities(&profile);
    assert_eq!(
        validate_observed_capabilities(&capabilities).unwrap(),
        declared_capabilities_with_profiles(&profile)
    );
    assert!(
        capabilities
            .0
            .contains(&AGENT_CHAT_CONVERSATIONS_CAPABILITY.into())
    );
    assert!(
        capabilities
            .0
            .contains(&AGENT_CHAT_TRANSCRIPT_CAPABILITY.into())
    );
    assert!(
        capabilities
            .0
            .contains(&AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY.into())
    );
    assert!(capabilities.0.contains(&ORCHESTRATION_CAPABILITY.into()));
    assert!(!capabilities.0.contains(&REVIEWED_PLAN_CAPABILITY.into()));
    assert!(
        !capabilities
            .0
            .contains(&PROVIDER_READINESS_CAPABILITY.into())
    );
    let runtime = build_runtime(
        directory.path(),
        &profile,
        CompatibilityAssessment::default(),
    )
    .unwrap();
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("request-1".into()),
            receipt_id: ReceiptId("receipt-1".into()),
            workspace_path: directory.path().display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::High,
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
        panic!("durable chat profile must create one conversation");
    };
    let summary = runtime
        .agent_chat_conversation(AgentChatConversationFrame::SummaryRequest {
            conversation_id: conversation_id.0.clone(),
        })
        .unwrap();
    assert!(matches!(
        summary,
        AgentChatConversationFrame::Summary(value)
            if value.selection.provider == AgentChatProvider::Codex
    ));
    let transcript = runtime
        .agent_chat_transcript(AgentChatTranscriptFrame::PageRequest {
            conversation_id: conversation_id.0.clone(),
            after_cursor: None,
            limit: 20,
        })
        .unwrap();
    assert!(matches!(
        transcript,
        AgentChatTranscriptFrame::Page(value)
            if value.conversation_id == conversation_id.0 && value.events.is_empty()
    ));
}

#[test]
fn selection_switch_mid_turn_is_accepted_and_applies_from_the_next_turn() {
    let directory = tempfile::tempdir().unwrap();
    let profile = RuntimeCapabilityProfile::new([RuntimeCapabilityFeature::AgentChat]);
    let runtime = build_runtime(
        directory.path(),
        &profile,
        CompatibilityAssessment::default(),
    )
    .unwrap();
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("create-mid-turn".into()),
            receipt_id: ReceiptId("receipt-create-mid-turn".into()),
            workspace_path: directory.path().display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "haiku".into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Ask,
            }),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id,
            run_id,
            ..
        },
    ] = created.as_slice()
    else {
        panic!("conversation creation must return durable identities");
    };
    for (request, queued) in [("running", false), ("queued-before", true)] {
        let request_id = AgentChatRequestId(request.into());
        let receipt_id = ReceiptId(format!("receipt-{request}"));
        runtime
            .agent_chat_intent(if queued {
                AgentChatIntentFrame::QueuePrompt {
                    request_id,
                    receipt_id,
                    conversation_id: conversation_id.clone(),
                    text: request.into(),
                    attachment_ids: vec![],
                }
            } else {
                AgentChatIntentFrame::SendPrompt {
                    request_id,
                    receipt_id,
                    conversation_id: conversation_id.clone(),
                    text: request.into(),
                    attachment_ids: vec![],
                }
            })
            .unwrap();
    }
    let database = rusqlite::Connection::open(directory.path().join("gent.db")).unwrap();
    database
        .execute(
            "UPDATE agent_chat_prompt_dispatches SET state = 'started', coordinator_id = 'daemon', host_epoch = 1 WHERE message_id = (SELECT message_id FROM conversation_messages WHERE text = 'running')",
            [],
        )
        .unwrap();
    database
        .execute(
            "UPDATE turns SET host_epoch = 1 WHERE turn_id = (SELECT turn_id FROM conversation_messages WHERE text = 'running')",
            [],
        )
        .unwrap();
    let policies = |database: &rusqlite::Connection| {
        database
            .query_row(
                "SELECT COUNT(*), COALESCE(MAX(revision), 0) FROM policies",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    let policies_before = policies(&database);
    let next = AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "gpt-5.6-luna".into(),
        effort: AgentChatEffort::Low,
        mode: AgentChatMode::Ask,
    };
    let switched = runtime
        .agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
            account_id: None,
            request_id: AgentChatRequestId("switch-mid-turn".into()),
            receipt_id: ReceiptId("receipt-switch-mid-turn".into()),
            conversation_id: conversation_id.clone(),
            parent_run_id: run_id.clone(),
            selection: next.clone(),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    let [AgentChatIntentFrame::Switched { run_id: child, .. }] = switched.as_slice() else {
        panic!("a mid-turn switch must be accepted");
    };
    assert_eq!(policies(&database), policies_before);
    let summary = || match runtime
        .agent_chat_conversation(AgentChatConversationFrame::SummaryRequest {
            conversation_id: conversation_id.0.clone(),
        })
        .unwrap()
    {
        AgentChatConversationFrame::Summary(value) => value,
        other => panic!("unexpected summary frame {other:?}"),
    };
    let pending = summary();
    assert_eq!(pending.selection, next);
    assert!(pending.selection_applies_next_turn);
    let run_of = |text: &str| {
        database
            .query_row(
                "SELECT run_id FROM conversation_messages WHERE text = ?1",
                [text],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
    };
    assert_eq!(run_of("running"), run_id.0);
    assert_eq!(run_of("queued-before"), child.0);
    database
        .execute(
            "UPDATE turns SET phase = 'completed' WHERE turn_id = (SELECT turn_id FROM conversation_messages WHERE text = 'running')",
            [],
        )
        .unwrap();
    assert!(!summary().selection_applies_next_turn);
}

#[test]
fn historical_import_is_durable_idempotent_and_precedes_live_prompts() {
    let directory = tempfile::tempdir().unwrap();
    let profile = RuntimeCapabilityProfile::new([RuntimeCapabilityFeature::AgentChat]);
    let runtime = build_runtime(
        directory.path(),
        &profile,
        CompatibilityAssessment::default(),
    )
    .unwrap();
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("create-history".into()),
            receipt_id: ReceiptId("receipt-history".into()),
            workspace_path: directory.path().display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "sonnet".into(),
                effort: AgentChatEffort::High,
                mode: AgentChatMode::Agent,
            }),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id,
            run_id,
            ..
        },
    ] = created.as_slice()
    else {
        panic!("conversation creation must return durable identities");
    };
    let entries = vec![
        HistoricalTranscriptEntry {
            source_id: "legacy-user-1".into(),
            kind: NormalizedTranscriptKind::UserMessage,
            text: "Explain this repository.".into(),
        },
        HistoricalTranscriptEntry {
            source_id: "legacy-assistant-1".into(),
            kind: NormalizedTranscriptKind::AssistantMessage,
            text: "It is a Flutter app.".into(),
        },
    ];
    for request_id in ["import-history", "retry-history"] {
        let result = runtime
            .agent_chat_intent(AgentChatIntentFrame::ImportTranscript {
                request_id: AgentChatRequestId(request_id.into()),
                conversation_id: conversation_id.clone(),
                run_id: run_id.clone(),
                entries: entries.clone(),
            })
            .unwrap();
        assert!(matches!(
            result.as_slice(),
            [AgentChatIntentFrame::TranscriptImported {
                imported_count: 2,
                ..
            }]
        ));
    }
    let transcript = runtime
        .agent_chat_transcript(AgentChatTranscriptFrame::PageRequest {
            conversation_id: conversation_id.0.clone(),
            after_cursor: None,
            limit: 20,
        })
        .unwrap();
    assert!(matches!(
        transcript,
        AgentChatTranscriptFrame::Page(value)
            if value.events.len() == 2
                && value.events[0].kind == NormalizedTranscriptKind::UserMessage
                && value.events[1].kind == NormalizedTranscriptKind::AssistantMessage
    ));
}

#[test]
fn readiness_profile_cannot_advertise_without_exact_private_authority() {
    let directory = tempfile::tempdir().unwrap();
    let profile = RuntimeCapabilityProfile::new([
        RuntimeCapabilityFeature::AgentChat,
        RuntimeCapabilityFeature::ProviderReadiness,
    ]);
    assert!(
        build_runtime(
            directory.path(),
            &profile,
            CompatibilityAssessment::default()
        )
        .is_err()
    );
}

fn chat_runtime(directory: &std::path::Path) -> crate::runtime_facade::RuntimeFacade {
    build_runtime(
        directory,
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatProjection,
        ]),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

fn create_conversation(
    runtime: &crate::runtime_facade::RuntimeFacade,
    key: &str,
    workspace: &std::path::Path,
) -> (
    gent_types::AgentChatConversationId,
    gent_types::AgentChatRunId,
) {
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId(format!("create-{key}")),
            receipt_id: ReceiptId(format!("receipt-create-{key}")),
            workspace_path: workspace.display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "sonnet".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            }),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id,
            run_id,
            ..
        },
    ] = created.as_slice()
    else {
        panic!("conversation creation must return durable identities");
    };
    (conversation_id.clone(), run_id.clone())
}

fn prompt_message(
    runtime: &crate::runtime_facade::RuntimeFacade,
    frame: AgentChatIntentFrame,
) -> String {
    let accepted = runtime.agent_chat_intent(frame).unwrap();
    let [AgentChatIntentFrame::Accepted { message_id, .. }] = accepted.as_slice() else {
        panic!("prompt must be accepted");
    };
    message_id.clone()
}

#[test]
fn queued_prompt_cancellation_is_durable_idempotent_and_typed_when_not_queued() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "cancel", directory.path());
    let sent = prompt_message(
        &runtime,
        AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("send".into()),
            receipt_id: ReceiptId("receipt-send".into()),
            conversation_id: conversation_id.clone(),
            text: "first".into(),
            attachment_ids: vec![],
        },
    );
    let queued = prompt_message(
        &runtime,
        AgentChatIntentFrame::QueuePromptWithTools {
            request_id: AgentChatRequestId("queued".into()),
            receipt_id: ReceiptId("receipt-queued".into()),
            conversation_id: conversation_id.clone(),
            text: "later".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        },
    );
    let cancel = |request: &str, receipt: &str, message: &str| {
        runtime.agent_chat_intent(AgentChatIntentFrame::CancelQueuedPrompt {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(receipt.into()),
            conversation_id: conversation_id.clone(),
            message_id: message.into(),
        })
    };
    assert_eq!(
        cancel("cancel-sent", "receipt-cancel-sent", &sent)
            .unwrap_err()
            .code,
        "queuedPromptNotCancelable"
    );
    let first = cancel("cancel-1", "receipt-cancel", &queued).unwrap();
    let [
        AgentChatIntentFrame::QueuedPromptCanceled {
            receipt,
            message_id,
            ..
        },
    ] = first.as_slice()
    else {
        panic!("queued prompt must be canceled");
    };
    assert_eq!(message_id, &queued);
    let retry = cancel("cancel-retry", "receipt-cancel", &queued).unwrap();
    assert!(matches!(
        retry.as_slice(),
        [AgentChatIntentFrame::QueuedPromptCanceled { receipt: retried, request_id, .. }]
            if retried == receipt && request_id.0 == "cancel-retry"
    ));
    assert_eq!(
        cancel("cancel-2", "receipt-cancel-2", &queued)
            .unwrap_err()
            .code,
        "queuedPromptNotCancelable"
    );
    let snapshot = runtime
        .agent_chat_projection(
            gent_protocol::AgentChatProjectionFrame::ConversationSnapshotRequest {
                request_id: "snapshot".into(),
                conversation_id: conversation_id.0.clone(),
                transcript_limit: 100,
                activity_limit: 100,
            },
        )
        .unwrap();
    let gent_protocol::AgentChatProjectionFrame::ConversationSnapshot { snapshot, .. } = snapshot
    else {
        panic!("snapshot request must return a snapshot");
    };
    let queue_facts = snapshot
        .activity
        .iter()
        .filter_map(|fact| match fact {
            gent_types::ConversationActivityFact::PromptQueued { message_id, .. } => {
                Some(("queued", message_id))
            }
            gent_types::ConversationActivityFact::PromptCanceled { message_id, .. } => {
                Some(("canceled", message_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(queue_facts, [("queued", &queued), ("canceled", &queued)]);
}

#[test]
fn steering_without_a_provider_lifecycle_leaves_the_queue_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "steer", directory.path());
    let queued = prompt_message(
        &runtime,
        AgentChatIntentFrame::QueuePrompt {
            request_id: AgentChatRequestId("queued".into()),
            receipt_id: ReceiptId("receipt-queued".into()),
            conversation_id: conversation_id.clone(),
            text: "later".into(),
            attachment_ids: vec![],
        },
    );
    let steer = runtime.agent_chat_intent(AgentChatIntentFrame::SteerQueuedPrompt {
        request_id: AgentChatRequestId("steer".into()),
        receipt_id: ReceiptId("receipt-steer".into()),
        conversation_id: conversation_id.clone(),
        message_id: queued.clone(),
    });
    assert!(steer.is_err());
    assert!(matches!(
        runtime
            .agent_chat_intent(AgentChatIntentFrame::CancelQueuedPrompt {
                request_id: AgentChatRequestId("cancel".into()),
                receipt_id: ReceiptId("receipt-steer".into()),
                conversation_id,
                message_id: queued.clone(),
            })
            .unwrap()
            .as_slice(),
        [AgentChatIntentFrame::QueuedPromptCanceled { message_id, .. }] if *message_id == queued
    ));
}

#[test]
fn switching_from_a_superseded_parent_is_a_typed_rejection() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, root) = create_conversation(&runtime, "switch", directory.path());
    let switch = |request: &str, parent: &gent_types::AgentChatRunId| {
        runtime.agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
            account_id: None,
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            conversation_id: conversation_id.clone(),
            parent_run_id: parent.clone(),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::High,
                mode: AgentChatMode::Agent,
            },
            context_policy: ContextPolicy::Preserve,
        })
    };
    assert!(matches!(
        switch("switch-1", &root).unwrap().as_slice(),
        [AgentChatIntentFrame::Switched { .. }]
    ));
    let error = switch("switch-2", &root).unwrap_err();
    assert_eq!(error.code, "selectionSwitchParentNotCurrent");
    assert_eq!(
        error.message,
        "the selection can change only from the conversation's current run"
    );
}

#[test]
fn conversation_reads_never_inspect_the_workspace_git_repository() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join(".git"),
        "gitdir: missing-repository-metadata\n",
    )
    .unwrap();
    let runtime = chat_runtime(directory.path());
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("create-broken-git".into()),
            receipt_id: ReceiptId("receipt-create-broken-git".into()),
            workspace_path: workspace.path().display().to_string(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "sonnet".into(),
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
        panic!("conversation creation must return a durable identity");
    };
    let started = std::time::Instant::now();
    let summary = runtime
        .agent_chat_conversation(AgentChatConversationFrame::SummaryRequest {
            conversation_id: conversation_id.0.clone(),
        })
        .unwrap();
    let detail = runtime
        .agent_chat_conversation(AgentChatConversationFrame::DetailRequest {
            conversation_id: conversation_id.0.clone(),
        })
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(matches!(summary, AgentChatConversationFrame::Summary(_)));
    assert!(matches!(detail, AgentChatConversationFrame::Detail(_)));
}

async fn archive_over_ipc(
    runtime: &crate::runtime_facade::RuntimeFacade,
    capabilities: &[&str],
    conversation_id: &gent_types::AgentChatConversationId,
) -> serde_json::Value {
    let (mut reader, mut writer) = tokio::io::duplex(8192);
    let request = serde_json::to_value(AgentChatIntentFrame::ArchiveConversation {
        request_id: AgentChatRequestId("archive".into()),
        receipt_id: ReceiptId("receipt-archive".into()),
        conversation_id: conversation_id.clone(),
    })
    .unwrap();
    let capabilities = gent_types::CapabilitySet(
        capabilities
            .iter()
            .map(|capability| (*capability).to_owned())
            .collect(),
    );
    assert!(
        crate::agent_chat_transport::dispatch_port(&mut writer, runtime, &capabilities, &request)
            .await
            .unwrap()
    );
    gent_protocol::read_json_frame::<_, serde_json::Value>(&mut reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn archiving_over_ipc_is_receipted_negotiated_and_refuses_new_prompts() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "archive", directory.path());
    let intents = gent_protocol::AGENT_CHAT_INTENTS_CAPABILITY;
    let archive = gent_protocol::AGENT_CHAT_ARCHIVE_CAPABILITY;
    assert!(
        declared_capabilities_with_profiles(&RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat
        ]))
        .0
        .iter()
        .any(|capability| capability == archive)
    );
    let refused = archive_over_ipc(&runtime, &[intents], &conversation_id).await;
    assert_eq!(
        refused["body"]["code"], "unsupportedCapability",
        "{refused}"
    );
    let first = archive_over_ipc(&runtime, &[intents, archive], &conversation_id).await;
    assert_eq!(first["type"], "conversationArchived", "{first}");
    assert_eq!(first["body"]["conversationId"], conversation_id.0.as_str());
    assert_eq!(first["body"]["receipt"]["receiptId"], "receipt-archive");
    let replay = archive_over_ipc(&runtime, &[intents, archive], &conversation_id).await;
    assert_eq!(replay, first);
    let rejected = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("after-archive".into()),
            receipt_id: ReceiptId("receipt-after-archive".into()),
            conversation_id: conversation_id.clone(),
            text: "hello".into(),
            attachment_ids: vec![],
        })
        .unwrap_err();
    assert_eq!(rejected.code, "conversationArchived");
}

#[test]
fn a_prompt_past_the_inline_limit_is_refused_with_its_typed_code_and_one_at_the_limit_is_saved() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "long", directory.path());
    let send = |id: &str, text: String| AgentChatIntentFrame::SendPrompt {
        request_id: AgentChatRequestId(id.into()),
        receipt_id: ReceiptId(format!("receipt-{id}")),
        conversation_id: conversation_id.clone(),
        text,
        attachment_ids: vec![],
    };
    let queue = AgentChatIntentFrame::QueuePrompt {
        request_id: AgentChatRequestId("queued-over".into()),
        receipt_id: ReceiptId("receipt-queued-over".into()),
        conversation_id: conversation_id.clone(),
        text: "q".repeat(gent_types::MAX_PROMPT_BYTES + 1),
        attachment_ids: vec![],
    };
    for over in [
        send("over", "o".repeat(gent_types::MAX_PROMPT_BYTES + 1)),
        queue,
    ] {
        let rejected = runtime.agent_chat_intent(over).unwrap_err();
        assert_eq!(rejected.code, "promptTooLarge");
        assert!(rejected.message.contains("1048576"));
    }
    let at_limit = "a".repeat(gent_types::MAX_PROMPT_BYTES);
    assert!(
        runtime
            .agent_chat_intent(send("at-limit", at_limit.clone()))
            .is_ok()
    );
}

#[test]
fn an_idle_selection_switch_is_followed_as_one_summary_delta() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, run_id) = create_conversation(&runtime, "summary", directory.path());
    let start = gent_protocol::ProjectionCursor {
        value: runtime
            .agent_chat_projection_follow(
                &conversation_id.0,
                &gent_protocol::ProjectionCursor { value: 0 },
                None,
            )
            .unwrap()
            .last()
            .map_or(0, |delta| {
                serde_json::to_value(delta).unwrap()["body"]["cursor"]["value"]
                    .as_u64()
                    .unwrap_or_default()
            }),
    };
    let switched = runtime
        .agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
            account_id: None,
            request_id: AgentChatRequestId("switch".into()),
            receipt_id: ReceiptId("receipt-switch".into()),
            conversation_id: conversation_id.clone(),
            parent_run_id: run_id,
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "sonnet".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Ask,
            },
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Switched {
            run_id: new_run, ..
        },
    ] = switched.as_slice()
    else {
        panic!("an idle switch must be accepted");
    };
    let deltas = runtime
        .agent_chat_projection_follow(&conversation_id.0, &start, None)
        .unwrap();
    let [delta] = deltas.as_slice() else {
        panic!("an idle switch must project exactly one delta: {deltas:?}");
    };
    let wire = serde_json::to_value(delta).unwrap();
    assert_eq!(wire["type"], "summary", "{wire}");
    assert_eq!(wire["body"]["runId"], new_run.0.as_str());
    assert_eq!(
        wire["body"]["summary"]["conversationId"],
        conversation_id.0.as_str()
    );
    assert_eq!(wire["body"]["summary"]["selection"]["mode"], "ask");
    let after = gent_protocol::ProjectionCursor {
        value: wire["body"]["cursor"]["value"].as_u64().unwrap(),
    };
    assert!(
        runtime
            .agent_chat_projection_follow(&conversation_id.0, &after, None)
            .unwrap()
            .is_empty()
    );
}

async fn rename_over_ipc(
    runtime: &crate::runtime_facade::RuntimeFacade,
    capabilities: &[&str],
    conversation_id: &gent_types::AgentChatConversationId,
    receipt: &str,
    title: Option<&str>,
) -> serde_json::Value {
    let (mut reader, mut writer) = tokio::io::duplex(8192);
    let request = serde_json::to_value(AgentChatIntentFrame::RenameConversation(
        gent_protocol::AgentChatRename {
            request_id: AgentChatRequestId(format!("request-{receipt}")),
            receipt_id: ReceiptId(receipt.into()),
            conversation_id: conversation_id.clone(),
            title: title.map(str::to_owned),
        },
    ))
    .unwrap();
    let capabilities = gent_types::CapabilitySet(
        capabilities
            .iter()
            .map(|capability| (*capability).to_owned())
            .collect(),
    );
    assert!(
        crate::agent_chat_transport::dispatch_port(&mut writer, runtime, &capabilities, &request)
            .await
            .unwrap()
    );
    gent_protocol::read_json_frame::<_, serde_json::Value>(&mut reader)
        .await
        .unwrap()
}

fn projection_end(
    runtime: &crate::runtime_facade::RuntimeFacade,
    conversation_id: &gent_types::AgentChatConversationId,
) -> gent_protocol::ProjectionCursor {
    let value = runtime
        .agent_chat_projection_follow(
            &conversation_id.0,
            &gent_protocol::ProjectionCursor { value: 0 },
            None,
        )
        .unwrap()
        .last()
        .map_or(0, |delta| {
            serde_json::to_value(delta).unwrap()["body"]["cursor"]["value"]
                .as_u64()
                .unwrap_or_default()
        });
    gent_protocol::ProjectionCursor { value }
}

#[tokio::test]
async fn a_rename_during_a_turn_is_receipted_negotiated_and_followed_as_the_summary_title() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "rename", directory.path());
    runtime
        .agent_chat_intent(AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("turn".into()),
            receipt_id: ReceiptId("receipt-turn".into()),
            conversation_id: conversation_id.clone(),
            text: "hello".into(),
            attachment_ids: vec![],
        })
        .unwrap();
    let intents = gent_protocol::AGENT_CHAT_INTENTS_CAPABILITY;
    let rename = gent_protocol::AGENT_CHAT_RENAME_CAPABILITY;
    assert!(
        declared_capabilities_with_profiles(&RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat
        ]))
        .0
        .iter()
        .any(|capability| capability == rename)
    );
    let refused = rename_over_ipc(&runtime, &[intents], &conversation_id, "r1", Some("x")).await;
    assert_eq!(
        refused["body"]["code"], "unsupportedCapability",
        "{refused}"
    );
    let start = projection_end(&runtime, &conversation_id);
    let both = [intents, rename];
    let first = rename_over_ipc(
        &runtime,
        &both,
        &conversation_id,
        "r1",
        Some("  Bounds audit "),
    )
    .await;
    assert_eq!(first["type"], "conversationRenamed", "{first}");
    assert_eq!(first["body"]["title"], "Bounds audit");
    assert_eq!(first["body"]["receipt"]["receiptId"], "r1");
    let replay = rename_over_ipc(
        &runtime,
        &both,
        &conversation_id,
        "r1",
        Some("  Bounds audit "),
    )
    .await;
    assert_eq!(replay, first);
    let deltas = runtime
        .agent_chat_projection_follow(&conversation_id.0, &start, None)
        .unwrap();
    let summaries: Vec<_> = deltas
        .iter()
        .map(|delta| serde_json::to_value(delta).unwrap())
        .filter(|wire| wire["type"] == "summary")
        .collect();
    let [summary] = summaries.as_slice() else {
        panic!("a rename must project exactly one summary delta: {deltas:?}");
    };
    assert_eq!(summary["body"]["summary"]["title"], "Bounds audit");
    let AgentChatConversationFrame::Summary(read) = runtime
        .agent_chat_conversation(AgentChatConversationFrame::SummaryRequest {
            conversation_id: conversation_id.0.clone(),
        })
        .unwrap()
    else {
        panic!("a summary read must return a summary");
    };
    assert_eq!(read.title.as_deref(), Some("Bounds audit"));
    let cleared = rename_over_ipc(&runtime, &both, &conversation_id, "r2", None).await;
    assert_eq!(cleared["type"], "conversationRenamed", "{cleared}");
    assert!(cleared["body"]["title"].is_null(), "{cleared}");
}

#[tokio::test]
async fn a_rename_of_an_unknown_conversation_or_with_an_invalid_title_is_typed() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = chat_runtime(directory.path());
    let (conversation_id, _) = create_conversation(&runtime, "rename-errors", directory.path());
    let both = [
        gent_protocol::AGENT_CHAT_INTENTS_CAPABILITY,
        gent_protocol::AGENT_CHAT_RENAME_CAPABILITY,
    ];
    let missing = gent_types::AgentChatConversationId("missing".into());
    let unknown = rename_over_ipc(&runtime, &both, &missing, "r1", Some("Name")).await;
    assert_eq!(unknown["body"]["code"], "conversationNotFound", "{unknown}");
    let long = "x".repeat(gent_types::MAX_CONVERSATION_LABEL_BYTES + 1);
    let invalid = rename_over_ipc(&runtime, &both, &conversation_id, "r2", Some(&long)).await;
    assert_eq!(invalid["body"]["code"], "titleInvalid", "{invalid}");
}
