use super::*;
use gent_drivers::codex_session::CodexSettingsOutcome;
use gent_ports::{AgentChatProjectionLedger, AgentChatReadLedger, AgentChatSelectionLedger};
use gent_types::{AgentChatSelectionPendingReason, AgentChatSelectionSwitch, ContextPolicy};

fn running(
    runner: &Runner,
) -> (
    SqliteLedger,
    ApprovedCodexHost<SqliteLedger, Runner, Resolver>,
) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation = setup_conversation(&ledger);
    save(&ledger, &conversation, "active", "first");
    runner.state.lock().unwrap().settings_live = true;
    let mut host = host(&ledger, runner.clone());
    host.tick().unwrap();
    (ledger, host)
}

fn switch_to(ledger: &SqliteLedger, next: &gent_types::AgentChatSelection) {
    let switched = ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch-receipt".into()),
            idempotency_key: "switch".into(),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-a".into()),
            parent_run_id: AgentChatRunId("run-a".into()),
            run_id: AgentChatRunId("child".into()),
            selection: next.clone(),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    assert_eq!(switched.run_id.0, "run-a");
}

fn pending_reason(ledger: &SqliteLedger) -> Option<AgentChatSelectionPendingReason> {
    ledger
        .read_agent_chat_summary("conversation-a")
        .unwrap()
        .selection_pending
        .map(|pending| pending.reason)
}

fn settle(
    runner: &Runner,
    host: &mut ApprovedCodexHost<SqliteLedger, Runner, Resolver>,
    outcome: CodexSettingsOutcome,
) {
    runner
        .state
        .lock()
        .unwrap()
        .effects
        .push_back(vec![CodexRunnerEffect::Settings(outcome)]);
    host.tick().unwrap();
}

#[test]
fn a_model_change_mid_turn_is_sent_to_the_running_codex_turn_and_applied_when_codex_confirms() {
    let runner = Runner::default();
    let (ledger, mut host) = running(&runner);
    let mut next = selection();
    next.model = "gpt-5.6-luna".into();
    switch_to(&ledger, &next);
    assert_eq!(
        pending_reason(&ledger),
        Some(AgentChatSelectionPendingReason::Applying)
    );
    host.tick().unwrap();
    host.tick().unwrap();
    assert_eq!(runner.state.lock().unwrap().settings.len(), 1);

    settle(&runner, &mut host, CodexSettingsOutcome::Applied);
    assert_eq!(pending_reason(&ledger), None);
    host.tick().unwrap();
    assert_eq!(runner.state.lock().unwrap().settings.len(), 1);
}

#[test]
fn a_change_codex_cannot_take_mid_turn_is_pending_for_the_next_turn_with_codex_reason() {
    let runner = Runner::default();
    let (ledger, mut host) = running(&runner);
    let mut next = selection();
    next.effort = gent_types::AgentChatEffort::High;
    switch_to(&ledger, &next);
    host.tick().unwrap();
    settle(
        &runner,
        &mut host,
        CodexSettingsOutcome::NextTurn {
            message: Some("targetUnavailable".into()),
        },
    );
    assert_eq!(
        pending_reason(&ledger),
        Some(AgentChatSelectionPendingReason::ProviderAppliesNextTurn)
    );
    assert_eq!(
        ledger
            .read_agent_chat_summary("conversation-a")
            .unwrap()
            .selection,
        next
    );
    let projected = serde_json::to_string(
        &ledger
            .agent_chat_projection_page(&AgentChatConversationId("conversation-a".into()), 0, 100)
            .unwrap()
            .events,
    )
    .unwrap();
    assert!(projected.contains(r#""state":"nextTurn""#));
    assert!(projected.contains("targetUnavailable"));
}

#[test]
fn a_mode_change_mid_turn_is_never_sent_to_codex_and_waits_for_the_next_turn() {
    let runner = Runner::default();
    let (ledger, mut host) = running(&runner);
    let mut next = selection();
    next.mode = gent_types::AgentChatMode::Plan;
    switch_to(&ledger, &next);
    host.tick().unwrap();
    assert!(runner.state.lock().unwrap().settings.is_empty());
    assert_eq!(
        pending_reason(&ledger),
        Some(AgentChatSelectionPendingReason::ProviderAppliesNextTurn)
    );
}
