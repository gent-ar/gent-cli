use gent_core::{GoalDraft, GoalUserCommand, apply_user_command, create_goal, replaced_goal};
use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatQueuedPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger,
    ConversationActivityLedger, GoalLedger, GoalWrite, Ledger, NormalizedSessionBatchLedger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptOrigin, AgentChatPromptSaved,
    AgentChatProvider, AgentChatRequestId, AgentChatRunId, AgentChatSelection,
    ConversationActivityFact, ConversationActivityScope, GoalConversationActivity,
    GoalDispatchState, GoalRecord, GoalStatus, GoalStatusReason, HostEpoch, PromptHoldReason,
    ReceiptId, ToolActivity, ToolPhase, WorkspaceRecord,
};
use rusqlite::params;

use super::SqliteLedger;

fn seed(ledger: &SqliteLedger) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create-receipt".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("conversation-1".into()),
                run_id: AgentChatRunId("run-1".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
}

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    seed(&ledger);
    ledger
}

fn goal(id: &str, now: u64) -> GoalRecord {
    create_goal(
        GoalDraft {
            goal_id: id.into(),
            conversation_id: AgentChatConversationId("conversation-1".into()),
            objective: format!("Complete {id}"),
            token_budget: None,
            accounted_through_ordinal: 0,
        },
        now,
    )
    .unwrap()
}

fn create(request_id: &str) -> AgentChatPromptCreate {
    AgentChatPromptCreate {
        request_id: AgentChatRequestId(request_id.into()),
        receipt_id: ReceiptId(format!("receipt-{request_id}")),
        host_epoch: HostEpoch(1),
        conversation_id: AgentChatConversationId("conversation-1".into()),
        disposition: AgentChatPromptDisposition::Send,
        text: "work".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    }
}

fn prompt(ledger: &SqliteLedger, request_id: &str) -> AgentChatPromptSaved {
    ledger.save_agent_chat_prompt(&create(request_id)).unwrap()
}

fn continuation_origin() -> AgentChatPromptOrigin {
    AgentChatPromptOrigin::GoalContinuation {
        goal_id: "goal-1".into(),
        continues_after_ordinal: 1,
    }
}

fn tool(tool_use_id: &str, phase: ToolPhase) -> ToolActivity {
    ToolActivity {
        tool_use_id: tool_use_id.into(),
        tool_name: "Bash".into(),
        phase,
        output_digest: None,
        input: None,
        parent_tool_use_id: None,
    }
}

#[test]
fn every_goal_revision_is_durable_and_published_as_one_activity_fact() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.sqlite");
    let first = goal("goal-1", 10);
    {
        let ledger = SqliteLedger::open(&path).unwrap();
        seed(&ledger);
        assert_eq!(
            ledger
                .create_goal(None, None, &first, HostEpoch(1))
                .unwrap(),
            GoalWrite::Updated(first.clone())
        );
        assert_eq!(ledger.active_goals().unwrap(), vec![first.clone()]);
        ledger.close_ingress(HostEpoch(1)).unwrap();
        ledger.fence_and_open(HostEpoch(1)).unwrap();
    }
    let reopened = SqliteLedger::open(&path).unwrap();
    assert_eq!(
        reopened.current_goal("conversation-1").unwrap(),
        Some(first.clone())
    );
    let paused = apply_user_command(&first, 1, GoalUserCommand::Pause, 20).unwrap();
    assert_eq!(
        reopened
            .replace_goal(&first, &paused, HostEpoch(2))
            .unwrap(),
        GoalWrite::Updated(paused.clone())
    );
    assert!(reopened.active_goals().unwrap().is_empty());
    let facts = reopened
        .agent_chat_projection_page(&AgentChatConversationId("conversation-1".into()), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.payload["activity"]["type"] == "goalUpdated")
        .map(|event| event.payload["activity"]["goal"]["status"].clone())
        .collect::<Vec<_>>();
    assert_eq!(facts, ["active", "paused"]);
}

#[test]
fn replacements_are_compare_and_swap_on_the_exact_revision() {
    let ledger = ledger();
    let first = goal("goal-1", 10);
    ledger
        .create_goal(None, None, &first, HostEpoch(1))
        .unwrap();
    let paused = apply_user_command(&first, 1, GoalUserCommand::Pause, 20).unwrap();
    ledger.replace_goal(&first, &paused, HostEpoch(1)).unwrap();
    let cleared = apply_user_command(&first, 1, GoalUserCommand::Clear, 30).unwrap();
    assert_eq!(
        ledger.replace_goal(&first, &cleared, HostEpoch(1)).unwrap(),
        GoalWrite::Current(Some(paused.clone()))
    );
    let mut altered = apply_user_command(&paused, 2, GoalUserCommand::Clear, 30).unwrap();
    altered.objective = "Different".into();
    assert!(
        ledger
            .replace_goal(&paused, &altered, HostEpoch(1))
            .is_err()
    );
    assert!(
        ledger
            .replace_goal(&paused, &cleared, HostEpoch(9))
            .is_err()
    );
}

#[test]
fn a_new_goal_atomically_clears_its_unsettled_predecessor() {
    let ledger = ledger();
    let first = goal("goal-1", 10);
    ledger
        .create_goal(None, None, &first, HostEpoch(1))
        .unwrap();
    let second = goal("goal-2", 20);
    assert_eq!(
        ledger
            .create_goal(None, None, &second, HostEpoch(1))
            .unwrap(),
        GoalWrite::Current(Some(first.clone()))
    );
    let replaced = replaced_goal(&first, 20).unwrap();
    ledger
        .create_goal(Some(&first), Some(&replaced), &second, HostEpoch(1))
        .unwrap();
    assert_eq!(
        ledger.find_goal("goal-1").unwrap().unwrap().status,
        GoalStatus::Cleared
    );
    assert_eq!(ledger.current_goal("conversation-1").unwrap(), Some(second));
}

#[test]
fn turn_observations_expose_continuations_dispatch_and_usage() {
    let ledger = ledger();
    let user = prompt(&ledger, "request-1");
    let continuation = ledger
        .save_agent_chat_prompt_with_origin(&create("goal-request"), &continuation_origin())
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(
            &user.message.message_id,
            &user.run_id,
            HostEpoch(1),
        )
        .unwrap();
    {
        let connection = ledger.lock().unwrap();
        connection
            .execute(
                "UPDATE turns SET phase = 'completed' WHERE turn_id = ?1",
                [&user.message.turn_id],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation-1', 'failure-1', 'lifecycle', ?1)",
                params![serde_json::json!({"turnId": user.message.turn_id, "lifecycle": {"type": "event", "event": {"type": "providerFailure", "classification": "rateLimited"}}}).to_string()],
            )
            .unwrap();
    }
    let scope = |cursor| ConversationActivityScope {
        conversation_id: "conversation-1".into(),
        run_id: "run-1".into(),
        turn_id: user.message.turn_id.clone(),
        host_epoch: HostEpoch(1),
        cursor,
    };
    for fact in [
        ConversationActivityFact::ContextUsage {
            scope: scope(901),
            used_tokens: 120,
            window_tokens: None,
        },
        ConversationActivityFact::ContextUsage {
            scope: scope(902),
            used_tokens: 80,
            window_tokens: Some(200_000),
        },
        ConversationActivityFact::TokenUsage {
            scope: scope(905),
            usage: gent_types::TokenUsage {
                input_tokens: 18,
                output_tokens: 155,
                cache_read_tokens: 35_894,
                cache_creation_tokens: 8_843,
            },
        },
        ConversationActivityFact::ToolActivity {
            scope: scope(903),
            activity: tool("tool-a", ToolPhase::Started),
        },
        ConversationActivityFact::ToolActivity {
            scope: scope(904),
            activity: tool("tool-a", ToolPhase::Completed),
        },
    ] {
        ledger.append_conversation_activity(&fact).unwrap();
    }
    let turns = ledger.goal_turns("conversation-1", 0).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].dispatch, GoalDispatchState::Pending);
    assert_eq!(turns[0].tokens, 44_910);
    assert_eq!(
        turns[0].failure,
        Some(gent_types::ProviderFailureClassification::RateLimited)
    );
    assert_eq!(turns[0].continuation_of, None);
    assert_eq!(turns[1].continuation_of.as_deref(), Some("goal-1"));
    assert_eq!(turns[1].dispatch, GoalDispatchState::AwaitingReadiness);
    assert!(!turns[1].held);
    assert_eq!(
        ledger.goal_turns("conversation-1", 1).unwrap()[0].message_id,
        continuation.message.message_id
    );
}

#[test]
fn goal_c1_a_provider_started_turn_keeps_the_conversation_busy() {
    let ledger = ledger();
    assert_eq!(
        ledger.goal_conversation_activity("conversation-1").unwrap(),
        GoalConversationActivity::Quiet
    );
    let turn = ledger
        .start_provider_turn("conversation-1", "run-1", HostEpoch(1))
        .unwrap();
    assert_eq!(
        ledger.goal_conversation_activity("conversation-1").unwrap(),
        GoalConversationActivity::Working
    );
    ledger
        .settle_provider_turn(&turn, HostEpoch(1), gent_types::DurableTurnPhase::Completed)
        .unwrap();
    assert_eq!(
        ledger.goal_conversation_activity("conversation-1").unwrap(),
        GoalConversationActivity::Quiet
    );
}

#[test]
fn goal_c4_a_queued_prompt_canceled_before_delivery_is_observed_as_withdrawn() {
    let ledger = ledger();
    let mut queued = create("queued-request");
    queued.disposition = AgentChatPromptDisposition::Queue;
    let saved = ledger.save_agent_chat_prompt(&queued).unwrap();
    ledger
        .cancel_queued_agent_chat_prompt(
            &ReceiptId("cancel-receipt".into()),
            HostEpoch(1),
            &AgentChatConversationId("conversation-1".into()),
            &saved.message.message_id,
        )
        .unwrap();
    let turns = ledger.goal_turns("conversation-1", 0).unwrap();
    assert_eq!(turns.len(), 1);
    assert!(turns[0].withdrawn);
    assert!(turns[0].phase.is_terminal());
}

type ObservedPromptCase = (
    &'static str,
    &'static [(&'static str, &'static str)],
    (bool, bool),
);

#[test]
fn held_released_canceled_and_withdrawn_prompts_are_observed_from_their_own_run() {
    let ledger = ledger();
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO runs (run_id, parent_run_id, provider, conversation_id) VALUES ('run-2', 'run-1', 'claude', 'conversation-1')",
            [],
        )
        .unwrap();
    let cases: [ObservedPromptCase; 7] = [
        ("plain", &[], (false, false)),
        ("held", &[("held", "run-1")], (true, false)),
        (
            "released",
            &[("held", "run-1"), ("released", "run-1")],
            (false, false),
        ),
        (
            "canceled",
            &[("held", "run-1"), ("canceled", "run-1")],
            (false, true),
        ),
        ("withdrawn", &[("withdrawn", "run-1")], (false, true)),
        ("held-before-switch", &[("held", "run-2")], (false, false)),
        (
            "withdrawn-before-switch",
            &[("withdrawn", "run-2")],
            (false, false),
        ),
    ];
    let mut cursor = 9_000;
    let mut expected = Vec::new();
    for (request_id, facts, observed) in cases {
        let saved = prompt(&ledger, request_id);
        let message_id = saved.message.message_id;
        for (kind, run_id) in facts {
            cursor += 1;
            let scope = ConversationActivityScope {
                conversation_id: "conversation-1".into(),
                run_id: (*run_id).into(),
                turn_id: saved.message.turn_id.clone(),
                host_epoch: HostEpoch(1),
                cursor,
            };
            let message_id = message_id.clone();
            let receipt_id = format!("receipt-{request_id}");
            let fact = match *kind {
                "held" => ConversationActivityFact::PromptHeld {
                    scope,
                    message_id,
                    receipt_id,
                    reason: PromptHoldReason::ProviderInstall,
                },
                "released" => ConversationActivityFact::PromptReleased { scope, message_id },
                "canceled" => ConversationActivityFact::PromptCanceled { scope, message_id },
                _ => ConversationActivityFact::PromptWithdrawn {
                    scope,
                    message_id,
                    receipt_id,
                    text: "work".into(),
                    attachments: vec![],
                },
            };
            ledger.append_conversation_activity(&fact).unwrap();
        }
        expected.push((message_id, observed));
    }
    let observed = ledger
        .goal_turns("conversation-1", 0)
        .unwrap()
        .into_iter()
        .map(|turn| (turn.message_id, (turn.held, turn.withdrawn)))
        .collect::<Vec<_>>();
    assert_eq!(observed, expected);
}

#[test]
fn every_prompt_carries_its_typed_origin_on_live_and_restored_transcript_rows() {
    let ledger = ledger();
    let user = prompt(&ledger, "request-1");
    let continuation = ledger
        .save_agent_chat_prompt_with_origin(&create("goal-request"), &continuation_origin())
        .unwrap();
    let page = ledger
        .read_agent_chat_transcript("conversation-1", None, 10)
        .unwrap();
    let origins = page
        .events
        .iter()
        .map(|event| (event.event_id.clone(), event.origin.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        origins,
        [
            (
                format!("user:{}", user.message.message_id),
                Some(AgentChatPromptOrigin::User {
                    client_request_id: Some("request-1".into()),
                })
            ),
            (
                format!("user:{}", continuation.message.message_id),
                Some(continuation_origin())
            ),
        ]
    );
    let projection = ledger
        .agent_chat_projection_page(&AgentChatConversationId("conversation-1".into()), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == "transcript")
        .map(|event| event.payload["origin"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        projection,
        [
            serde_json::json!({"kind": "user", "clientRequestId": "request-1"}),
            serde_json::json!({"kind": "goalContinuation", "goalId": "goal-1", "continuesAfterOrdinal": 1}),
        ]
    );
}

#[test]
fn the_summary_shows_the_current_goal_until_it_is_cleared() {
    let ledger = ledger();
    let summaries = || -> i64 {
        ledger
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'summary'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let shown = || {
        ledger
            .read_agent_chat_summary("conversation-1")
            .unwrap()
            .goal
    };
    assert_eq!(shown(), None);
    let first = goal("goal-1", 10);
    ledger
        .create_goal(None, None, &first, HostEpoch(1))
        .unwrap();
    let mut blocked = apply_user_command(&first, 1, GoalUserCommand::Pause, 20).unwrap();
    blocked.status = GoalStatus::Blocked;
    blocked.note = Some("Needs a key".into());
    let before = summaries();
    ledger.replace_goal(&first, &blocked, HostEpoch(1)).unwrap();
    assert!(summaries() > before);
    assert_eq!(
        shown(),
        Some(gent_types::AgentChatConversationGoal {
            status: GoalStatus::Blocked,
            note: Some("Needs a key".into()),
            waits_for_command: false,
        })
    );
    let cleared = apply_user_command(&blocked, 2, GoalUserCommand::Clear, 30).unwrap();
    ledger
        .replace_goal(&blocked, &cleared, HostEpoch(1))
        .unwrap();
    assert_eq!(shown(), None);
}

#[test]
fn a_goal_set_aside_is_stored_as_a_goal_the_released_version_can_read() {
    let ledger = ledger();
    let first = goal("goal-1", 10);
    ledger
        .create_goal(None, None, &first, HostEpoch(1))
        .unwrap();
    let blocked = GoalRecord {
        status: GoalStatus::Blocked,
        reason: GoalStatusReason::ModelBlocked,
        revision: 2,
        active_since: None,
        ..first.clone()
    };
    ledger.replace_goal(&first, &blocked, HostEpoch(1)).unwrap();
    let aside = gent_core::followed_up_goal(&blocked, 20).unwrap();
    ledger.replace_goal(&blocked, &aside, HostEpoch(1)).unwrap();
    assert_eq!(aside.status, GoalStatus::SetAside);
    assert_eq!(
        ledger.current_goal("conversation-1").unwrap(),
        Some(aside.clone())
    );
    assert_eq!(ledger.find_goal("goal-1").unwrap(), Some(aside.clone()));
    let stored = |query: &str| {
        ledger
            .lock()
            .unwrap()
            .query_row(query, [], |row| row.get::<_, String>(0))
            .unwrap()
    };
    assert_eq!(
        stored("SELECT json_extract(record_json, '$.status') FROM conversation_goals"),
        "paused"
    );
    for query in [
        "SELECT json_extract(payload, '$.goal.status') FROM conversation_activity_facts ORDER BY cursor DESC LIMIT 1",
        "SELECT json_extract(payload, '$.activity.goal.status') FROM events ORDER BY cursor DESC LIMIT 1",
        "SELECT json_extract(payload, '$.activity.goal.status') FROM agent_chat_projection_events WHERE kind = 'activity' ORDER BY cursor DESC LIMIT 1",
    ] {
        assert_eq!(stored(query), "paused", "{query}");
    }
    let shown = ledger
        .agent_chat_projection_page(&AgentChatConversationId("conversation-1".into()), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.payload["activity"]["type"] == "goalUpdated")
        .map(|event| event.payload["activity"]["goal"]["status"].clone())
        .next_back();
    assert_eq!(shown, Some("setAside".into()));
    let resumed_by_released = GoalRecord {
        status: GoalStatus::Active,
        reason: GoalStatusReason::UserResumed,
        revision: 4,
        active_since: Some(30),
        ..aside
    };
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversation_goals SET revision = 4, status = 'active', record_json = ?1",
            [serde_json::to_string(&resumed_by_released).unwrap()],
        )
        .unwrap();
    assert_eq!(
        ledger.current_goal("conversation-1").unwrap(),
        Some(resumed_by_released)
    );
}
