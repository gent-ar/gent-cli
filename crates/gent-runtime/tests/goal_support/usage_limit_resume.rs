use gent_ports::{
    AgentChatQueuedPromptLedger, AgentChatReadLedger, ConversationDelegationLedger,
    ConversationStateLedger, Ledger, NormalizedSessionBatchLedger, RunLease, RunSessionBinding,
};
use gent_runtime::UsageLimitResumeService;
use gent_types::{
    AgentChatConversationState, AgentChatConversationStateChange as Change, AgentChatFailureCode,
    AgentChatPromptDisposition, AgentChatPromptOrigin, AgentChatPromptSaved, DurableTurnPhase,
    GoalStatus, NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend, NormalizedTranscriptKind, ProviderFailureClassification, ReceiptId,
};

use super::goal_support::{Harness, Releasing};

const NOW: u64 = 1_900_000_000_000;
const RESETS_AT: u64 = NOW / 1_000 + 3_600;
const AFTER_RESET: u64 = (RESETS_AT + 60) * 1_000;
const MINUTE: u64 = 60_000;

fn change(harness: &Harness, receipt: &str, change: &Change) -> AgentChatConversationState {
    harness
        .ledger
        .change_conversation_state(
            &ReceiptId(receipt.into()),
            harness.epoch,
            &harness.conversation,
            change,
            NOW,
        )
        .unwrap()
        .1
}

fn opted_in() -> Harness {
    let harness = Harness::new();
    change(&harness, "opt-in", &Change::ResumeAtReset { enabled: true });
    harness
}

fn limit(harness: &Harness, saved: &AgentChatPromptSaved, resets_at: Option<u64>) {
    let classification = ProviderFailureClassification::RateLimited;
    let turn_id = saved.message.turn_id.clone();
    let run_id = saved.run_id.0.clone();
    harness
        .ledger
        .claim_run_lease(&RunLease {
            run_id: run_id.clone(),
            coordinator_id: "provider-host".into(),
            host_epoch: harness.epoch,
        })
        .unwrap();
    harness
        .ledger
        .save_run_session_binding(&RunSessionBinding {
            run_id: run_id.clone(),
            provider_session_id: "session".into(),
        })
        .unwrap();
    harness
        .ledger
        .append_normalized_session_batch(&NormalizedSessionBatch {
            coordinator_id: "provider-host".into(),
            conversation_id: harness.conversation.0.clone(),
            run_id: run_id.clone(),
            turn_id: turn_id.clone(),
            host_epoch: harness.epoch,
            lifecycle_event_id: format!("failure-{turn_id}"),
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ProviderFailure {
                    classification,
                    message: "limited".into(),
                    resets_at,
                },
            },
            transcript: Some(NormalizedTranscriptAppend {
                event_id: AgentChatFailureCode::provider_failure_event_id(
                    classification,
                    resets_at,
                    &turn_id,
                ),
                turn_id,
                run_id,
                kind: NormalizedTranscriptKind::Notice,
                text: "limited".into(),
                is_partial: false,
            }),
            activity_event_id: None,
            activity: None,
        })
        .unwrap();
    harness.settle(saved, DurableTurnPhase::Failed);
}

fn limited_user_turn(harness: &mut Harness, resets_at: Option<u64>) {
    harness.user_prompt(AgentChatPromptDisposition::Send);
    let started = harness.start_next();
    limit(harness, &started, resets_at);
}

fn tick(harness: &Harness, now: u64) {
    let failures = UsageLimitResumeService::new(harness.ledger.clone())
        .tick(
            harness.epoch,
            now,
            &mut Releasing(harness.ledger.clone(), harness.epoch),
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(failures, Vec::<String>::new());
}

fn state(harness: &Harness) -> AgentChatConversationState {
    harness
        .ledger
        .read_agent_chat_summary(&harness.conversation.0)
        .unwrap()
        .state
}

fn resume_at(harness: &Harness) -> Option<u64> {
    state(harness)
        .usage_limit_resume
        .map(|resume| resume.resume_at_unix_ms)
}

fn prompts(harness: &Harness) -> usize {
    origins(harness).len()
}

fn origins(harness: &Harness) -> Vec<Option<AgentChatPromptOrigin>> {
    harness
        .ledger
        .read_agent_chat_transcript(&harness.conversation.0, None, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == NormalizedTranscriptKind::UserMessage)
        .map(|event| event.origin)
        .collect()
}

#[test]
fn a_limited_turn_continues_once_after_the_reset() {
    let mut harness = opted_in();
    limited_user_turn(&mut harness, Some(RESETS_AT));
    tick(&harness, NOW);
    let at = resume_at(&harness).unwrap();
    assert!(at > RESETS_AT * 1_000 && at < AFTER_RESET);
    tick(&harness, at - 1);
    assert_eq!(prompts(&harness), 1);
    tick(&harness, at);
    tick(&harness, at + 1);
    assert_eq!(prompts(&harness), 2);
    assert_eq!(resume_at(&harness), None);
    assert!(matches!(
        origins(&harness)[1],
        Some(AgentChatPromptOrigin::UsageLimitResume { .. })
    ));
}

#[test]
fn a_host_that_slept_past_the_reset_continues_on_its_next_tick() {
    let mut harness = opted_in();
    limited_user_turn(&mut harness, Some(RESETS_AT));
    tick(&harness, NOW);
    tick(&harness, NOW + 86_400_000);
    assert_eq!(prompts(&harness), 2);
}

#[test]
fn nothing_continues_without_the_opt_in_or_a_known_reset() {
    let mut off = Harness::new();
    limited_user_turn(&mut off, Some(RESETS_AT));
    tick(&off, NOW);
    assert_eq!(state(&off).usage_limit_resume, None);
    change(
        &off,
        "late-opt-in",
        &Change::ResumeAtReset { enabled: true },
    );
    tick(&off, NOW);
    assert!(resume_at(&off).is_some());

    let mut unknown = opted_in();
    limited_user_turn(&mut unknown, None);
    tick(&unknown, NOW);
    assert_eq!(resume_at(&unknown), None);
}

#[test]
fn a_still_limited_provider_is_retried_three_times_and_then_left_alone() {
    let mut harness = opted_in();
    limited_user_turn(&mut harness, Some(RESETS_AT));
    tick(&harness, NOW);
    let mut now = AFTER_RESET;
    for delay in [2 * MINUTE, 5 * MINUTE, 15 * MINUTE] {
        tick(&harness, now);
        let continued = harness.start_next();
        limit(&harness, &continued, None);
        tick(&harness, now);
        assert_eq!(resume_at(&harness), Some(now + delay));
        now += delay;
    }
    tick(&harness, now);
    let last = harness.start_next();
    limit(&harness, &last, None);
    tick(&harness, now);
    assert_eq!(resume_at(&harness), None);
    tick(&harness, now + 86_400_000);
    assert_eq!(prompts(&harness), 5);
}

#[test]
fn a_user_prompt_stop_archive_or_opt_out_cancels_the_wait() {
    let waiting = || {
        let mut harness = opted_in();
        limited_user_turn(&mut harness, Some(RESETS_AT));
        tick(&harness, NOW);
        assert!(resume_at(&harness).is_some());
        harness
    };
    let mut prompted = waiting();
    prompted.user_prompt(AgentChatPromptDisposition::Send);
    let stopped = waiting();
    stopped
        .ledger
        .stop_agent_chat_conversation(
            &gent_types::Command {
                receipt_id: ReceiptId("stop".into()),
                idempotency_key: "stop".into(),
                host_epoch: stopped.epoch,
                kind: "agentChatInterrupt".into(),
                payload: serde_json::Value::Null,
            },
            &stopped.conversation,
        )
        .unwrap();
    let archived = waiting();
    change(&archived, "archive", &Change::Archive);
    let opted_out = waiting();
    change(&opted_out, "out", &Change::ResumeAtReset { enabled: false });
    for (harness, expected) in [(prompted, 2), (stopped, 1), (archived, 1), (opted_out, 1)] {
        assert_eq!(resume_at(&harness), None);
        tick(&harness, AFTER_RESET);
        assert_eq!(prompts(&harness), expected);
    }
}

#[test]
fn a_usage_limited_goal_resumes_through_the_goal_and_not_through_a_second_prompt() {
    let harness = opted_in();
    harness.set("Ship", None, NOW / 1_000);
    harness.tick(NOW / 1_000 + 1);
    let running = harness.start_next();
    limit(&harness, &running, Some(RESETS_AT));
    harness.tick(NOW / 1_000 + 2);
    assert_eq!(harness.current().status, GoalStatus::UsageLimited);
    tick(&harness, NOW);
    tick(&harness, AFTER_RESET);
    assert_eq!(harness.current().status, GoalStatus::Active);
    assert_eq!(prompts(&harness), 1);
    assert_eq!(harness.tick(AFTER_RESET / 1_000).admitted.len(), 1);
    assert_eq!(resume_at(&harness), None);
    assert_eq!(prompts(&harness), 2);
}

#[test]
fn a_stop_before_the_wait_is_scheduled_keeps_the_limited_turn_stopped() {
    let mut harness = opted_in();
    limited_user_turn(&mut harness, Some(RESETS_AT));
    harness
        .ledger
        .halt_idle_conversation(&harness.conversation.0)
        .unwrap();
    tick(&harness, NOW);
    assert_eq!(resume_at(&harness), None);
    tick(&harness, AFTER_RESET);
    assert_eq!(prompts(&harness), 1);
}

#[test]
fn a_due_resume_leaves_no_deadline_behind_while_a_goal_is_already_active() {
    let mut harness = opted_in();
    limited_user_turn(&mut harness, Some(RESETS_AT));
    tick(&harness, NOW);
    harness.set("Ship", None, NOW / 1_000);
    assert!(resume_at(&harness).is_some());
    tick(&harness, AFTER_RESET);
    assert_eq!(harness.current().status, GoalStatus::Active);
    assert_eq!(resume_at(&harness), None);
    assert_eq!(harness.ledger.next_conversation_deadline().unwrap(), None);
    assert_eq!(prompts(&harness), 1);
}
