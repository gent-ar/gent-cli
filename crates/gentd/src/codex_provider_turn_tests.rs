use gent_drivers::codex_control::CodexControlRequest;
use gent_drivers::codex_runner::CodexRunnerEffect;
use gent_drivers::codex_session::CodexSteerOutcome;
use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{
    AgentChatPromptLedger, ConversationActivityLedger, ConversationLedger, PendingPermissionLedger,
};
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatRequestId, AgentChatRunId, ConversationActivityFact,
    DurableTurnPhase, HostEpoch, NormalizedLifecycleSignal, NormalizedProviderEvent, ReceiptId,
    TurnPhase,
};

use super::codex_warm_pool_tests::Pool;

#[path = "codex_provider_turn_summary_tests.rs"]
mod summaries;

fn emit(pool: &mut Pool, run_id: &str, effects: Vec<CodexRunnerEffect>) {
    pool.runner
        .state
        .lock()
        .unwrap()
        .run_effects
        .entry(run_id.into())
        .or_default()
        .push_back(effects);
    pool.host.tick().unwrap();
}

fn provider_turn_started() -> Vec<CodexRunnerEffect> {
    vec![
        CodexRunnerEffect::ProviderTurnStarted,
        CodexRunnerEffect::Fact(PublicWireFact::Event(
            NormalizedProviderEvent::TurnStarted {
                turn_id: "native-turn-2".into(),
            },
        )),
    ]
}

fn phases(pool: &Pool, run_id: &str) -> Vec<DurableTurnPhase> {
    pool.ledger
        .list_run_turns(run_id)
        .unwrap()
        .into_iter()
        .map(|turn| turn.phase)
        .collect()
}

fn queue(
    pool: &mut Pool,
    conversation: &AgentChatConversationId,
    text: &str,
) -> AgentChatPromptSaved {
    let saved = pool
        .ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("queued-{text}")),
            receipt_id: ReceiptId(format!("queued-receipt-{text}")),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Queue,
            attachment_ids: vec![],
            tool_source_ids: vec![],
            text: text.into(),
        })
        .unwrap();
    crate::readiness_test_support::release(&pool.ledger, &saved);
    pool.host.tick().unwrap();
    saved
}

fn steered(pool: &Pool) -> Vec<String> {
    pool.runner
        .state
        .lock()
        .unwrap()
        .steers
        .iter()
        .map(|(message_id, _)| message_id.clone())
        .collect()
}

fn facts(
    pool: &Pool,
    conversation: &AgentChatConversationId,
    run_id: &str,
) -> Vec<ConversationActivityFact> {
    pool.ledger
        .read_conversation_activity_page(&conversation.0, run_id, 0, 64)
        .unwrap()
        .facts
}

#[test]
fn a_queued_message_joins_a_turn_codex_started_on_its_own() {
    let mut pool = Pool::new(4);
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    pool.finish(&run_id);
    emit(&mut pool, &run_id, provider_turn_started());
    let provider_turn = pool
        .ledger
        .list_run_turns(&run_id)
        .unwrap()
        .pop()
        .unwrap()
        .turn_id;

    let queued = queue(&mut pool, &conversation, "join");
    let message_id = queued.message.message_id;
    assert_eq!(steered(&pool), std::slice::from_ref(&message_id));
    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::Steer(CodexSteerOutcome::Consumed {
            message_id: message_id.clone(),
        })],
    );

    assert!(
        facts(&pool, &conversation, &run_id)
            .iter()
            .any(|fact| matches!(
                fact,
                ConversationActivityFact::PromptSteered { scope, message_id: joined, .. }
                    if scope.turn_id == provider_turn && *joined == message_id
            ))
    );
    let (_, _, submitted) = pool.counts();
    assert!(submitted.is_empty(), "{submitted:?}");
}

#[test]
fn a_message_still_unread_when_codex_goes_idle_runs_as_the_next_turn() {
    let mut pool = Pool::new(4);
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    pool.finish(&run_id);
    emit(&mut pool, &run_id, provider_turn_started());
    let provider_turn = pool
        .ledger
        .list_run_turns(&run_id)
        .unwrap()
        .pop()
        .unwrap()
        .turn_id;
    let queued = queue(&mut pool, &conversation, "unread");
    let message_id = queued.message.message_id;
    assert_eq!(steered(&pool), std::slice::from_ref(&message_id));

    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::SessionState { idle: true }],
    );

    assert_eq!(
        pool.ledger
            .find_turn(&provider_turn)
            .unwrap()
            .unwrap()
            .phase,
        DurableTurnPhase::Completed
    );
    assert!(
        facts(&pool, &conversation, &run_id)
            .iter()
            .any(|fact| matches!(
                fact,
                ConversationActivityFact::PromptSteerRejected {
                    scope, message_id: returned, reason, ..
                } if scope.turn_id == provider_turn
                    && *returned == message_id
                    && reason == "providerUnconfirmed"
            ))
    );
    let (_, _, submitted) = pool.counts();
    assert_eq!(submitted, ["unread"]);
}

#[test]
fn a_turn_codex_starts_on_its_own_is_a_gent_turn_that_owns_its_approval_and_completion() {
    let mut pool = Pool::new(4);
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    pool.finish(&run_id);

    emit(&mut pool, &run_id, provider_turn_started());
    let turns = pool.ledger.list_run_turns(&run_id).unwrap();
    assert_eq!(turns.len(), 2);
    let provider_turn = turns.last().unwrap().turn_id.clone();
    assert_ne!(turns.last().unwrap().phase, DurableTurnPhase::Completed);
    assert!(pool.host.needs_drive());

    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::ControlRequest(CodexControlRequest {
            request_id: serde_json::json!(7),
            request_key: "7".into(),
            method: "item/commandExecution/requestApproval".into(),
            tool_use_id: "call-7".into(),
            tool_name: "Bash".into(),
            input: None,
            child_id: None,
        })],
    );
    let pending = pool
        .ledger
        .pending_permission(&conversation, &AgentChatRunId(run_id.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(pending.binding.turn_id, provider_turn);

    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::Fact(PublicWireFact::Lifecycle(
            NormalizedLifecycleSignal::RootPhase {
                phase: TurnPhase::Ready,
            },
        ))],
    );
    assert_eq!(
        phases(&pool, &run_id),
        [DurableTurnPhase::Completed, DurableTurnPhase::Completed]
    );
    assert!(!pool.host.needs_drive());
}

#[test]
fn codex_reporting_its_thread_idle_closes_a_provider_turn_it_never_completed() {
    let mut pool = Pool::new(4);
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    pool.finish(&run_id);
    emit(&mut pool, &run_id, provider_turn_started());
    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::SessionState { idle: false }],
    );
    assert!(pool.host.needs_drive());

    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::SessionState { idle: true }],
    );

    assert_eq!(
        phases(&pool, &run_id),
        [DurableTurnPhase::Completed, DurableTurnPhase::Completed]
    );
    assert!(!pool.host.needs_drive());
}

#[test]
fn a_provider_turn_does_not_open_while_the_client_turn_is_live() {
    let mut pool = Pool::new(4);
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    emit(&mut pool, &run_id, provider_turn_started());
    assert_eq!(pool.ledger.list_run_turns(&run_id).unwrap().len(), 1);
}
