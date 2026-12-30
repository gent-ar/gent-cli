use gent_ports::{
    AgentChatPromptLedger, AgentChatRunContextReader, AgentChatWorkspaceLedger,
    ConversationActivityLedger, PolicyLedger, ReviewedPlanLedger, WorkspaceLedger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunContextOrigin, AgentChatRunId, AgentChatSelection, ContextPolicy, HostEpoch,
    PermissionMode, PlanArtifact, PlanRevision, PlanStatus, PolicyRecord, PolicyScope, ReceiptId,
    ReviewedPlanId, StartImplementationRequest, WorkspaceRecord,
};

use super::SqliteLedger;

fn selection() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "gpt-5.6".into(),
        effort: AgentChatEffort::High,
        mode: AgentChatMode::Plan,
    }
}

fn seeded() -> (SqliteLedger, PlanArtifact, StartImplementationRequest) {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_workspace(&WorkspaceRecord {
            workspace_id: "workspace-1".into(),
            canonical_path: "/workspace".into(),
        })
        .unwrap();
    ledger
        .save_policy(&PolicyRecord {
            policy_id: "policy-1".into(),
            workspace_id: "workspace-1".into(),
            scope: PolicyScope::ProviderPermissions,
            revision: 1,
            mode: PermissionMode::AskEveryTime,
            containment: gent_types::Containment::Sandboxed,
            allowed_tools: vec![],
            allowed_categories: vec![],
            allowed_commands: Vec::new(),
        })
        .unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create-receipt".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("conversation-1".into()),
                run_id: AgentChatRunId("run-1".into()),
                selection: selection(),
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    let prompt = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("prompt-1".into()),
            receipt_id: ReceiptId("prompt-receipt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-1".into()),
            disposition: AgentChatPromptDisposition::Send,
            text: "Make the change".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET phase = 'completed' WHERE turn_id = ?1",
            [&prompt.message.turn_id],
        )
        .unwrap();
    let plan = PlanArtifact {
        plan_id: ReviewedPlanId("plan-1".into()),
        conversation_id: AgentChatConversationId("conversation-1".into()),
        source_run_id: AgentChatRunId("run-1".into()),
        source_turn_id: prompt.message.turn_id,
        revision: PlanRevision(1),
        content_digest_sha256: PlanArtifact::content_digest("1. Update one file"),
        status: PlanStatus::ReadyForReview,
        content: "1. Update one file".into(),
    };
    let request = StartImplementationRequest {
        request_id: AgentChatRequestId("approve-1".into()),
        receipt_id: ReceiptId("approve-receipt".into()),
        idempotency_key: "approve-key".into(),
        host_epoch: HostEpoch(1),
        policy_workspace_id: "workspace-1".into(),
        policy_revision: 1,
        conversation_id: plan.conversation_id.clone(),
        plan_id: plan.plan_id.clone(),
        plan_revision: plan.revision,
        plan_content_digest_sha256: plan.content_digest_sha256.clone(),
        parent_run_id: plan.source_run_id.clone(),
        selection: selection(),
        context_policy: ContextPolicy::Clear,
        instructions: None,
    };
    (ledger, plan, request)
}

#[test]
fn trusted_plan_approval_is_atomic_retry_safe_and_clear_has_no_session_boundary() {
    let (ledger, plan, request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    let first = ledger.approve_reviewed_plan(&request).unwrap().result;
    let retry = ledger.approve_reviewed_plan(&request).unwrap().result;
    assert_eq!(first, retry);
    assert_eq!(first.context_through_ordinal, 0);
    let context = ledger
        .read_agent_chat_run_context(&first.conversation_id, &first.implementation_run_id)
        .unwrap();
    assert_eq!(context.origin, AgentChatRunContextOrigin::ReviewedPlan);
    assert_eq!(context.context_policy, ContextPolicy::Clear);
    assert_eq!(context.context_through_ordinal, 0);
    assert_eq!(first.receipt.host_epoch, HostEpoch(1));
    let bindings: u64 = ledger
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM run_session_bindings WHERE run_id = ?1",
            [&first.implementation_run_id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bindings, 0);
    assert_eq!(
        ledger
            .reviewed_plan("conversation-1", &ReviewedPlanId("plan-1".into()))
            .unwrap()
            .unwrap()
            .status,
        PlanStatus::Approved
    );
}

#[test]
fn preserve_context_freezes_the_existing_history_ordinal() {
    let (ledger, plan, mut request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    request.context_policy = ContextPolicy::Preserve;
    let expected: u64 = ledger
        .lock()
        .unwrap()
        .query_row(
            "SELECT COALESCE(MAX(ordinal), 0) FROM conversation_message_ordinals WHERE conversation_id = ?1",
            ["conversation-1"],
            |row| row.get(0),
        )
        .unwrap();

    let result = ledger.approve_reviewed_plan(&request).unwrap().result;

    assert!(expected > 0);
    assert_eq!(result.context_policy, ContextPolicy::Preserve);
    assert_eq!(result.context_through_ordinal, expected);
    let context = ledger
        .read_agent_chat_run_context(&result.conversation_id, &result.implementation_run_id)
        .unwrap();
    assert_eq!(context.context_policy, ContextPolicy::Preserve);
    assert_eq!(context.context_through_ordinal, expected);
}

#[test]
fn exact_revision_and_current_policy_are_rechecked_before_any_child_exists() {
    use gent_ports::LedgerError::Rejected;
    use gent_types::AgentChatRejection::{
        PlanApprovalParentNotCurrent, PlanApprovalPolicyChanged, PlanNotReviewable,
    };
    let (ledger, plan, mut request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    request.plan_content_digest_sha256 = "b".repeat(64);
    assert!(matches!(
        ledger.approve_reviewed_plan(&request),
        Err(Rejected(PlanNotReviewable))
    ));
    request.plan_content_digest_sha256 = plan.content_digest_sha256.clone();
    request.policy_revision = 2;
    assert!(matches!(
        ledger.approve_reviewed_plan(&request),
        Err(Rejected(PlanApprovalPolicyChanged))
    ));
    let stale_parent = StartImplementationRequest {
        parent_run_id: AgentChatRunId("run-older".into()),
        ..request.clone()
    };
    assert!(matches!(
        ledger.approve_reviewed_plan(&stale_parent),
        Err(Rejected(PlanApprovalParentNotCurrent))
    ));
    ledger
        .reject_reviewed_plan(&plan.plan_id, plan.revision, &plan.content_digest_sha256)
        .unwrap();
    request.policy_revision = 1;
    assert!(matches!(
        ledger.approve_reviewed_plan(&request),
        Err(Rejected(PlanNotReviewable))
    ));
    assert!(matches!(
        ledger.reject_reviewed_plan(&plan.plan_id, plan.revision, &plan.content_digest_sha256),
        Err(Rejected(PlanNotReviewable))
    ));
}

#[test]
fn approval_instructions_reach_the_implementation_prompt_and_its_retry() {
    let (ledger, plan, mut request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    request.instructions = Some("Keep the public API unchanged.".into());
    let started = ledger.approve_reviewed_plan(&request).unwrap();
    let text = &started.prompt.message.text;
    assert!(text.contains(&plan.content));
    assert!(
        text.ends_with("<user-instructions>\nKeep the public API unchanged.\n</user-instructions>")
    );
    let retried = ledger.approve_reviewed_plan(&request).unwrap();
    assert_eq!(retried.prompt.message, started.prompt.message);
    request.instructions = Some("Something else.".into());
    assert!(ledger.approve_reviewed_plan(&request).is_err());
}

fn plan_event(ledger: &SqliteLedger, plan: &PlanArtifact) {
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('conversation-1', 1000, 'plan-event', ?1, 'run-1', 'plan', ?2, 0)",
            [&plan.source_turn_id, &plan.content],
        )
        .unwrap();
}

#[test]
fn a_completed_plan_turn_awaits_review_until_its_published_artifact_exists() {
    let (ledger, plan, _) = seeded();
    assert!(ledger.plan_turns_awaiting_review().unwrap().is_empty());
    plan_event(&ledger, &plan);
    let awaiting = ledger.plan_turns_awaiting_review().unwrap();
    assert_eq!(
        (awaiting.len(), awaiting[0].content.as_str()),
        (1, plan.content.as_str())
    );
    ledger.save_trusted_plan(&plan).unwrap();
    ledger.save_trusted_plan(&plan).unwrap();
    assert!(ledger.plan_turns_awaiting_review().unwrap().is_empty());
    assert_eq!(
        ledger.current_conversation_plan("conversation-1").unwrap(),
        Some(plan.clone())
    );
    assert!(
        ledger
            .read_conversation_activity_page("conversation-1", "run-1", 0, 64)
            .unwrap()
            .facts
            .iter()
            .any(|fact| matches!(fact, gent_types::ConversationActivityFact::PlanUpdated { plan: published, .. } if *published == plan))
    );
}

fn feedback(request_id: &str) -> AgentChatPromptCreate {
    AgentChatPromptCreate {
        request_id: AgentChatRequestId(request_id.into()),
        receipt_id: ReceiptId(request_id.into()),
        host_epoch: HostEpoch(1),
        conversation_id: AgentChatConversationId("conversation-1".into()),
        disposition: AgentChatPromptDisposition::Send,
        text: "Add a license section".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    }
}

fn status(ledger: &SqliteLedger) -> PlanStatus {
    ledger
        .reviewed_plan("conversation-1", &ReviewedPlanId("plan-1".into()))
        .unwrap()
        .unwrap()
        .status
}

#[test]
fn a_user_prompt_rejects_the_plan_awaiting_review_and_runs_as_the_next_turn() {
    let (ledger, plan, _) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();

    let saved = ledger
        .save_agent_chat_prompt(&feedback("feedback-1"))
        .unwrap();

    assert_eq!(status(&ledger), PlanStatus::Rejected);
    assert_eq!(saved.disposition, AgentChatPromptDisposition::Send);
    let rejections = ledger
        .read_conversation_activity_page("conversation-1", "run-1", 0, 64)
        .unwrap()
        .facts
        .into_iter()
        .filter(|fact| matches!(fact, gent_types::ConversationActivityFact::PlanUpdated { plan: published, .. } if published.status == PlanStatus::Rejected && published.plan_id == plan.plan_id))
        .count();
    assert_eq!(rejections, 1);
    assert_eq!(
        ledger
            .save_agent_chat_prompt(&feedback("feedback-1"))
            .unwrap(),
        saved
    );
}

#[test]
fn a_plan_turn_already_answered_by_a_user_prompt_is_never_ingested() {
    let (ledger, plan, _) = seeded();
    plan_event(&ledger, &plan);
    ledger
        .save_agent_chat_prompt_with_origin(
            &feedback("goal-tick"),
            &gent_types::AgentChatPromptOrigin::GoalContinuation {
                goal_id: "goal-1".into(),
                continues_after_ordinal: 1,
            },
        )
        .unwrap();
    assert_eq!(ledger.plan_turns_awaiting_review().unwrap().len(), 1);

    ledger
        .save_agent_chat_prompt(&feedback("feedback-1"))
        .unwrap();

    assert_eq!(ledger.plan_turns_awaiting_review().unwrap().len(), 0);
}

#[test]
fn a_goal_continuation_leaves_the_plan_awaiting_review() {
    let (ledger, plan, _) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();

    ledger
        .save_agent_chat_prompt_with_origin(
            &feedback("goal-tick"),
            &gent_types::AgentChatPromptOrigin::GoalContinuation {
                goal_id: "goal-1".into(),
                continues_after_ordinal: 1,
            },
        )
        .unwrap();

    assert_eq!(status(&ledger), PlanStatus::ReadyForReview);
}

#[test]
fn approving_a_plan_admits_its_implementation_turn_in_the_same_transaction() {
    let (ledger, plan, request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    let started = ledger.approve_reviewed_plan(&request).unwrap();
    assert_eq!(started.prompt.run_id, started.result.implementation_run_id);
    assert!(started.prompt.message.text.contains(&plan.content));
    let released = |ledger: &SqliteLedger| {
        ledger
            .read_conversation_activity_page(
                "conversation-1",
                &started.result.implementation_run_id.0,
                0,
                64,
            )
            .unwrap()
            .facts
            .into_iter()
            .filter(|fact| {
                matches!(fact, gent_types::ConversationActivityFact::PromptReleased { message_id, scope }
                    if *message_id == started.prompt.message.message_id
                        && scope.turn_id == started.prompt.message.turn_id)
            })
            .count()
    };
    assert_eq!(released(&ledger), 1);
    let retried = ledger.approve_reviewed_plan(&request).unwrap();
    assert_eq!(retried.result, started.result);
    assert_eq!(retried.prompt.message, started.prompt.message);
    assert_eq!(released(&ledger), 1);
}

#[test]
fn a_plan_cannot_start_while_its_planning_run_is_still_working() {
    let (ledger, plan, request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE turns SET phase = 'active' WHERE turn_id = ?1",
            [&plan.source_turn_id],
        )
        .unwrap();
    assert!(matches!(
        ledger.approve_reviewed_plan(&request),
        Err(gent_ports::LedgerError::Rejected(
            gent_types::AgentChatRejection::PlanApprovalBlockedByActiveTurn
        ))
    ));
}

#[test]
fn only_a_provider_without_native_plans_uses_its_final_answer_as_the_plan() {
    let (ledger, plan, _) = seeded();
    let connection = ledger.lock().unwrap();
    connection
        .execute(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('conversation-1', 1000, 'answer-event', ?1, 'run-1', 'assistantMessage', '1. Plan from the final answer', 0)",
            [&plan.source_turn_id],
        )
        .unwrap();
    drop(connection);
    assert!(ledger.plan_turns_awaiting_review().unwrap().is_empty());
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_chat_run_selections SET provider = 'claurst' WHERE run_id = 'run-1'",
            [],
        )
        .unwrap();
    assert_eq!(
        ledger.plan_turns_awaiting_review().unwrap()[0].content,
        "1. Plan from the final answer"
    );
}

#[test]
fn a_plan_from_a_rewound_turn_is_neither_shown_nor_decided_until_the_rewind_is_undone() {
    let (ledger, plan, request) = seeded();
    plan_event(&ledger, &plan);
    let hide = |statement: &str| {
        ledger
            .lock()
            .unwrap()
            .execute(statement, [&plan.source_turn_id])
            .unwrap();
    };
    hide(
        "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES (?1, 'conversation-1')",
    );
    assert_eq!(ledger.plan_turns_awaiting_review().unwrap().len(), 0);
    hide("DELETE FROM agent_chat_hidden_turns WHERE turn_id = ?1");
    ledger.save_trusted_plan(&plan).unwrap();
    hide(
        "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES (?1, 'conversation-1')",
    );
    assert_eq!(
        ledger.current_conversation_plan("conversation-1").unwrap(),
        None
    );
    assert_eq!(
        ledger
            .reviewed_plan("conversation-1", &plan.plan_id)
            .unwrap(),
        None
    );
    assert!(ledger.approve_reviewed_plan(&request).is_err());
    assert!(
        ledger
            .reject_reviewed_plan(&plan.plan_id, plan.revision, &plan.content_digest_sha256)
            .is_err()
    );
    hide("DELETE FROM agent_chat_hidden_turns WHERE turn_id = ?1");
    assert_eq!(
        ledger.current_conversation_plan("conversation-1").unwrap(),
        Some(plan.clone())
    );
    ledger.approve_reviewed_plan(&request).unwrap();
}

#[test]
fn a_repeated_approval_after_a_restart_returns_the_started_run_and_a_changed_one_conflicts() {
    use gent_ports::Ledger;
    let (ledger, plan, request) = seeded();
    ledger.save_trusted_plan(&plan).unwrap();
    let started = ledger.approve_reviewed_plan(&request).unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    let epoch = ledger.fence_and_open(HostEpoch(1)).unwrap().epoch;
    let asked_again = StartImplementationRequest {
        host_epoch: epoch,
        ..request.clone()
    };
    for repeat in [&request, &asked_again] {
        let repeated = ledger.approve_reviewed_plan(repeat).unwrap();
        assert_eq!(repeated.result, started.result);
        assert_eq!(repeated.prompt.message, started.prompt.message);
    }
    let runs: u64 = ledger
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(runs, 2);
    let changed = StartImplementationRequest {
        instructions: Some("Something else.".into()),
        ..asked_again
    };
    assert!(ledger.approve_reviewed_plan(&changed).is_err());
    let late = StartImplementationRequest {
        request_id: AgentChatRequestId("approve-2".into()),
        receipt_id: ReceiptId("approve-receipt-2".into()),
        idempotency_key: "approve-key-2".into(),
        ..request
    };
    assert!(matches!(
        ledger.approve_reviewed_plan(&late),
        Err(gent_ports::LedgerError::StaleEpoch { .. })
    ));
}

#[test]
fn completed_turns_without_a_plan_never_hide_a_later_plan() {
    let (ledger, _, _) = seeded();
    let connection = ledger.lock().unwrap();
    for index in 0..18 {
        let turn_id = format!("later-turn-{index}");
        connection
            .execute(
                "INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase) VALUES (?1, 'conversation-1', 'run-1', ?2, 'completed')",
                rusqlite::params![turn_id, 100 + index],
            )
            .unwrap();
        let (kind, text) = match index {
            16 => ("plan", "\n\t\u{a0}"),
            17 => ("plan", "1. The real plan"),
            _ => ("assistantMessage", "Only an answer"),
        };
        connection
            .execute(
                "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('conversation-1', ?1, ?2, ?3, 'run-1', ?4, ?5, 0)",
                rusqlite::params![1000 + index, format!("later-event-{index}"), turn_id, kind, text],
            )
            .unwrap();
    }
    drop(connection);

    let awaiting = ledger.plan_turns_awaiting_review().unwrap();

    assert_eq!(
        awaiting
            .iter()
            .map(|turn| (turn.turn_id.as_str(), turn.content.as_str()))
            .collect::<Vec<_>>(),
        [("later-turn-17", "1. The real plan")]
    );
}
