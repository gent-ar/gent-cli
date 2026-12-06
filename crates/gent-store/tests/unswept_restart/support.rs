use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatDecisionId, AgentChatEffort,
    AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved,
    AgentChatProvider, AgentChatRequestId, AgentChatRunId, AgentChatSelection,
    ConversationActivityFact, ConversationActivityScope, HostEpoch, NormalizedProviderEvent,
    NormalizedSessionBatch, NormalizedSessionLifecycle, NormalizedTranscriptAppend,
    NormalizedTranscriptKind, PermissionCategory, PermissionDecisionBinding,
    PermissionDecisionRequest, PermissionRequest, PermissionRequestDigest, ReceiptId, ToolActivity,
    ToolPhase, WorkspaceRecord,
};

pub(super) const OWNER: &str = "daemon";

pub(super) fn selection(provider: AgentChatProvider) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: "model".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

pub(super) fn conversation(ledger: &SqliteLedger, name: &str) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{name}")),
                idempotency_key: format!("create-key-{name}"),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(name.into()),
                run_id: AgentChatRunId(format!("run-{name}")),
                selection: selection(AgentChatProvider::Codex),
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    ledger
        .claim_run_lease(&gent_ports::RunLease {
            run_id: format!("run-{name}"),
            coordinator_id: OWNER.into(),
            host_epoch: HostEpoch(1),
        })
        .unwrap();
    ledger
        .save_run_session_binding(&gent_ports::RunSessionBinding {
            run_id: format!("run-{name}"),
            provider_session_id: format!("session-{name}"),
        })
        .unwrap();
}

pub(super) fn prompt(
    ledger: &SqliteLedger,
    conversation: &str,
    request: &str,
    disposition: AgentChatPromptDisposition,
    epoch: u64,
) -> AgentChatPromptSaved {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            host_epoch: HostEpoch(epoch),
            conversation_id: AgentChatConversationId(conversation.into()),
            disposition,
            text: format!("text-{request}"),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(
            &saved.message.message_id,
            &saved.run_id,
            HostEpoch(epoch),
        )
        .unwrap();
    saved
}

pub(super) fn start(ledger: &SqliteLedger, provider: AgentChatProvider) -> AgentChatPromptSaved {
    let claimed = ledger
        .claim_agent_chat_prompt_dispatch(OWNER, HostEpoch(1), provider)
        .unwrap()
        .unwrap();
    let message = &claimed.message.message_id;
    ledger
        .begin_agent_chat_prompt_launch(message, OWNER, HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(message, OWNER, HostEpoch(1))
        .unwrap();
    claimed
}

pub(super) fn left_running(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    let turn = &saved.message.turn_id;
    let conversation = &saved.message.conversation_id;
    let batch = |id: &str, lifecycle, activity| NormalizedSessionBatch {
        coordinator_id: OWNER.into(),
        conversation_id: conversation.clone(),
        run_id: saved.run_id.0.clone(),
        turn_id: turn.clone(),
        host_epoch: HostEpoch(1),
        lifecycle_event_id: format!("lifecycle-{id}"),
        lifecycle,
        transcript: None,
        activity_event_id: Some(format!("activity-{id}")),
        activity: Some(activity),
    };
    ledger
        .append_normalized_session_batch(&batch(
            "child",
            NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ChildStarted {
                    child_id: "child".into(),
                    parent_tool_use_id: "agent".into(),
                },
            },
            ConversationActivityFact::ToolActivity {
                scope: ConversationActivityScope {
                    conversation_id: conversation.clone(),
                    run_id: saved.run_id.0.clone(),
                    turn_id: turn.clone(),
                    host_epoch: HostEpoch(1),
                    cursor: 0,
                },
                activity: ToolActivity {
                    tool_use_id: "server".into(),
                    tool_name: "Bash".into(),
                    phase: ToolPhase::Background,
                    input: None,
                    output_digest: None,
                    parent_tool_use_id: None,
                },
            },
        ))
        .unwrap();
    gent_ports::TranscriptLedger::append_normalized_transcript(
        ledger,
        &AgentChatConversationId(conversation.clone()),
        &NormalizedTranscriptAppend {
            event_id: "partial-reply".into(),
            turn_id: turn.clone(),
            run_id: saved.run_id.0.clone(),
            kind: NormalizedTranscriptKind::AssistantMessage,
            text: "partial reply".into(),
            is_partial: true,
        },
    )
    .unwrap();
    ledger
        .save_pending_permission(&permission(saved, "0", 1))
        .unwrap();
}

pub(super) fn permission(
    saved: &AgentChatPromptSaved,
    decision: &str,
    epoch: u64,
) -> PermissionDecisionRequest {
    PermissionDecisionRequest {
        binding: PermissionDecisionBinding {
            decision_id: AgentChatDecisionId(decision.into()),
            request_idempotency_key: format!("codex:{}:{decision}", saved.run_id.0),
            conversation_id: AgentChatConversationId(saved.message.conversation_id.clone()),
            run_id: saved.run_id.clone(),
            turn_id: saved.message.turn_id.clone(),
            policy_id: "policy".into(),
            policy_revision: 1,
            host_epoch: HostEpoch(epoch),
            request_digest_sha256: PermissionRequestDigest("a".repeat(64)),
        },
        request: PermissionRequest {
            tool_name: "shell".into(),
            category: PermissionCategory::Command,
            input: None,
            child_id: None,
        },
    }
}

pub(super) fn crash(ledger: &SqliteLedger) {
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
}
