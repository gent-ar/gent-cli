use gent_ports::{
    AgentChatPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger, ConversationLedger,
    Ledger, TranscriptLedger,
};
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatFailureCode,
    AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, CapabilitySet, DurableTurnPhase,
    HostEpoch, NormalizedLifecycleSignal, NormalizedTranscriptAppend, NormalizedTranscriptKind,
    ReceiptId, TurnPhase, WorkspaceRecord,
};

use gent_drivers::PublicProvider;
use gent_drivers::codex_runner::CodexRunnerEffect;
use gent_drivers::public_protocol::{
    PublicCompactionObservation, PublicWireFact, normalize_public_frame,
};

use crate::codex_prompt_lifecycle::{CodexPromptDispatchOutcome, CodexPromptLifecycle};
use crate::codex_prompt_lifecycle_tests::{Resolver, Runner, compatibility, profile};
use crate::public_driver_runtime::PublicDriversRuntime;

pub(crate) type Host = CodexPromptLifecycle<SqliteLedger, Runner, Resolver>;

pub(crate) fn started_host(directory: &std::path::Path) -> (SqliteLedger, Runner, Host) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation_id = AgentChatConversationId("conversation-a".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("conversation-receipt".into()),
                idempotency_key: "conversation-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id,
                run_id: AgentChatRunId("run-a".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-a".into(),
                canonical_path: "/workspace-a".into(),
            },
        )
        .unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("prompt-a".into()),
            receipt_id: ReceiptId("prompt-receipt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-a".into()),
            disposition: AgentChatPromptDisposition::Send,
            attachment_ids: vec![],
            tool_source_ids: vec![],
            text: "hello".into(),
        })
        .unwrap();
    crate::readiness_test_support::release(&ledger, &saved);
    let runner = Runner::default();
    let compatibility = compatibility();
    let runtime = PublicDriversRuntime::new(
        profile(&compatibility),
        Coordinator::new(ledger.clone(), CapabilitySet::default()),
        ledger.clone(),
        compatibility,
        runner.clone(),
        Resolver,
    )
    .unwrap()
    .with_attachment_roots(
        directory.join("attachments"),
        directory.join("codex-attachments"),
    );
    let mut host = CodexPromptLifecycle::new(runtime, "daemon-a".into());
    assert!(matches!(
        host.dispatch_next(HostEpoch(1)).unwrap(),
        CodexPromptDispatchOutcome::Started { .. }
    ));
    (ledger, runner, host)
}

#[test]
fn codex_poll_failure_retains_ownership_without_fabricating_terminal_settlement() {
    let directory = tempfile::tempdir().unwrap();
    let (ledger, runner, mut host) = started_host(directory.path());
    host.interrupt("run-a").unwrap();
    assert_eq!(runner.state.lock().unwrap().turn_interrupts, ["run-a"]);
    assert!(runner.state.lock().unwrap().signals.is_empty());
    runner.state.lock().unwrap().poll_failure = true;
    let error = host.poll("run-a", HostEpoch(1)).unwrap_err();
    assert!(error.to_string().contains("provider poll unavailable"));
    assert!(!error.to_string().contains("private runner detail"));
    assert!(
        ledger.find_event("codex:run-a:poll:1").unwrap().is_none(),
        "an unproven poll error must not create a terminal fact"
    );
    host.signal_active(gent_drivers::interrupt::ProcessTreeSignal::Interrupt)
        .unwrap();
    assert_eq!(
        runner.state.lock().unwrap().signals,
        [gent_drivers::interrupt::ProcessTreeSignal::Interrupt]
    );
}

fn failed_codex_turn(error: serde_json::Value) -> Vec<(String, Option<AgentChatFailureCode>)> {
    let directory = tempfile::tempdir().unwrap();
    let (ledger, runner, mut host) = started_host(directory.path());
    let frames = [
        serde_json::json!({"method":"turn/started","params":{"turn":{"id":"turn-a"}}}),
        serde_json::json!({"method":"turn/completed","params":{"turn":{"id":"turn-a","status":"failed","error":error}}}),
    ];
    let mut effects = vec![CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
        provider_session_id: "thread-a".into(),
    })];
    effects.extend(frames.iter().flat_map(|frame| {
        normalize_public_frame(PublicProvider::Codex, frame)
            .into_iter()
            .map(CodexRunnerEffect::Fact)
    }));
    runner.state.lock().unwrap().effects.push_back(effects);
    host.poll_active(HostEpoch(1)).unwrap();
    assert_eq!(
        ledger.list_run_turns("run-a").unwrap()[0].phase,
        DurableTurnPhase::Failed
    );
    ledger
        .read_agent_chat_transcript("conversation-a", None, 64)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == NormalizedTranscriptKind::Notice)
        .map(|event| (event.text, event.failure_code))
        .collect()
}

#[test]
fn an_unauthorized_codex_turn_fails_with_one_typed_sign_in_notice() {
    assert_eq!(
        failed_codex_turn(
            serde_json::json!({"codexErrorInfo":"unauthorized","message":"401 Unauthorized"})
        ),
        vec![(
            "Codex sign-in expired. Sign in again to continue.".into(),
            Some(AgentChatFailureCode::ProviderAuthRequired)
        )]
    );
    assert_eq!(
        failed_codex_turn(serde_json::json!({"message":"401 Unauthorized"})),
        vec![(
            "Codex ended the turn with an error.".into(),
            Some(AgentChatFailureCode::ProviderFailed)
        )]
    );
}

#[test]
fn codex_accepts_a_follow_up_after_a_turn_with_large_escaped_output() {
    let directory = tempfile::tempdir().unwrap();
    let (ledger, runner, mut host) = started_host(directory.path());
    let conversation = AgentChatConversationId("conversation-a".into());
    let first = &ledger.list_run_turns("run-a").unwrap()[0];
    let mut cursor = 0;
    for sequence in 0..22 {
        cursor = ledger
            .append_normalized_transcript(
                &conversation,
                &NormalizedTranscriptAppend {
                    event_id: format!("tool-output-{sequence}"),
                    turn_id: first.turn_id.clone(),
                    run_id: "run-a".into(),
                    kind: NormalizedTranscriptKind::ToolActivity,
                    text: "\"\\\n".repeat(7_800),
                    is_partial: false,
                },
            )
            .unwrap()
            .cursor;
    }
    let frames = [
        serde_json::json!({"method":"turn/started","params":{"turn":{"id":"turn-a"}}}),
        serde_json::json!({"method":"turn/completed","params":{"turn":{"id":"turn-a","status":"completed"}}}),
    ];
    let mut effects = vec![CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
        provider_session_id: "thread-a".into(),
    })];
    effects.extend(frames.iter().flat_map(|frame| {
        normalize_public_frame(PublicProvider::Codex, frame)
            .into_iter()
            .map(CodexRunnerEffect::Fact)
    }));
    runner.state.lock().unwrap().effects.push_back(effects);
    host.poll_active(HostEpoch(1)).unwrap();
    assert_eq!(
        ledger.list_run_turns("run-a").unwrap()[0].phase,
        DurableTurnPhase::Completed
    );

    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("follow-up".into()),
            receipt_id: ReceiptId("follow-up".into()),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Send,
            attachment_ids: vec![],
            tool_source_ids: vec![],
            text: "hello again".into(),
        })
        .unwrap();
    crate::readiness_test_support::release(&ledger, &saved);

    let dispatch = host.dispatch_next(HostEpoch(1)).unwrap();
    let notices = ledger
        .normalized_transcript_page(&conversation, cursor, 32)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == NormalizedTranscriptKind::Notice)
        .map(|event| event.text)
        .collect::<Vec<_>>();
    assert!(notices.is_empty(), "{notices:?}");
    assert!(matches!(
        dispatch,
        CodexPromptDispatchOutcome::Started { .. }
    ));
    assert_eq!(runner.state.lock().unwrap().submitted, ["hello again"]);
}

#[test]
fn every_classified_codex_failure_is_a_typed_code_on_the_turn_notice() {
    let code = |info: &str| {
        failed_codex_turn(serde_json::json!({"codexErrorInfo": info, "message": info}))
            .into_iter()
            .map(|(_, code)| code)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        code("usageLimitExceeded"),
        [Some(AgentChatFailureCode::ProviderRateLimited)]
    );
    assert_eq!(
        code("contextWindowExceeded"),
        [Some(AgentChatFailureCode::ProviderContextLimit)]
    );
    assert_eq!(
        code("serverOverloaded"),
        [Some(AgentChatFailureCode::ProviderOverloaded)]
    );
    assert_eq!(
        code("internalServerError"),
        [Some(AgentChatFailureCode::ProviderFailed)]
    );
}

#[test]
fn codex_compaction_observations_never_fail_the_owned_turn() {
    let directory = tempfile::tempdir().unwrap();
    let (_ledger, runner, mut host) = started_host(directory.path());
    runner.state.lock().unwrap().effects.push_back(vec![
        CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
            provider_session_id: "thread-a".into(),
        }),
        CodexRunnerEffect::Fact(PublicWireFact::Compaction(
            PublicCompactionObservation::Started,
        )),
        CodexRunnerEffect::Fact(PublicWireFact::Compaction(
            PublicCompactionObservation::Completed,
        )),
    ]);
    let batch = host.poll_active(HostEpoch(1)).unwrap();
    assert_eq!(batch.polled_runs, 1);
    assert_eq!(batch.exited_runs, 0, "compaction must not fail the run");
    assert_eq!(batch.facts, 3);
    runner
        .state
        .lock()
        .unwrap()
        .effects
        .push_back(vec![CodexRunnerEffect::Fact(PublicWireFact::Lifecycle(
            NormalizedLifecycleSignal::RootPhase {
                phase: TurnPhase::Ready,
            },
        ))]);
    let settled = host.poll_active(HostEpoch(1)).unwrap();
    assert_eq!((settled.facts, settled.exited_runs), (1, 0));
}

#[test]
fn a_reported_rate_limit_is_kept_for_the_meter_and_leaves_the_turn_running() {
    use gent_ports::ProviderUsageLedger;
    let directory = tempfile::tempdir().unwrap();
    let (ledger, runner, mut host) = started_host(directory.path());
    let mut effects = vec![CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
        provider_session_id: "thread-a".into(),
    })];
    effects.extend(
        normalize_public_frame(
            PublicProvider::Codex,
            &serde_json::json!({"method": "account/rateLimits/updated", "params": {"rateLimits": {
                "limitId": "codex",
                "primary": {"usedPercent": 40, "resetsAt": 4_000_000_000_u64, "windowDurationMins": 300},
                "secondary": {"usedPercent": 12, "resetsAt": 4_000_600_000_u64, "windowDurationMins": 10_080}
            }}}),
        )
        .into_iter()
        .map(CodexRunnerEffect::Fact),
    );
    runner.state.lock().unwrap().effects.push_back(effects);
    let batch = host.poll_active(HostEpoch(1)).unwrap();
    assert_eq!(batch.exited_runs, 0);
    let usage = ledger.provider_usage().unwrap();
    let limits = usage[0]
        .limits
        .iter()
        .map(|limit| (limit.window.as_str(), limit.used_percent, limit.exhausted))
        .collect::<Vec<_>>();
    assert_eq!(
        limits,
        [("primary", Some(40), false), ("secondary", Some(12), false)]
    );
    assert!(
        !ledger.list_run_turns("run-a").unwrap()[0]
            .phase
            .is_terminal()
    );
}
