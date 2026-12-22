use gent_drivers::claude_runner::ClaudeRunnerEffect;
use gent_ports::{AgentChatProjectionLedger, AgentChatReadLedger, AgentChatSelectionLedger};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRunId,
    AgentChatSelection, AgentChatSelectionPendingReason, AgentChatSelectionSwitch, ContextPolicy,
    HostEpoch, ReceiptId,
};

use super::{Scenario, queued_before_session};

fn launched() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Claude,
        model: "claude-test".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

fn sonnet() -> AgentChatSelection {
    AgentChatSelection {
        model: "sonnet".into(),
        ..launched()
    }
}

fn switch_to(scenario: &Scenario, selection: &AgentChatSelection) {
    let switched = scenario
        .ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch-receipt".into()),
            idempotency_key: "switch".into(),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation".into()),
            parent_run_id: AgentChatRunId("run".into()),
            run_id: AgentChatRunId("child".into()),
            selection: selection.clone(),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    assert_eq!(switched.run_id.0, "run");
}

fn summary(scenario: &Scenario) -> gent_types::AgentChatConversationSummary {
    scenario
        .ledger
        .read_agent_chat_summary("conversation")
        .unwrap()
}

fn requested(scenario: &mut Scenario) -> Vec<String> {
    scenario.host.tick().unwrap();
    let state = scenario.runner.0.lock().unwrap();
    let (settlement, requests) = state.selections.last().unwrap();
    requests
        .iter()
        .map(|(kind, _)| format!("gent-selection-{settlement}-{kind}"))
        .collect()
}

fn answer(scenario: &mut Scenario, answers: Vec<(String, Option<&str>)>) {
    scenario.runner.0.lock().unwrap().effects.push_back(
        answers
            .into_iter()
            .map(|(request_id, error)| ClaudeRunnerEffect::SelectionSettled {
                request_id,
                error: error.map(str::to_owned),
            })
            .collect(),
    );
    scenario.host.tick().unwrap();
}

#[test]
fn a_model_change_mid_turn_is_sent_to_the_live_process_and_applied_when_claude_confirms_it() {
    let mut scenario = queued_before_session();
    switch_to(&scenario, &sonnet());
    assert_eq!(
        summary(&scenario)
            .selection_pending
            .map(|pending| pending.reason),
        Some(AgentChatSelectionPendingReason::Applying)
    );

    let ids = requested(&mut scenario);
    let state = scenario.runner.0.lock().unwrap();
    let requests = &state.selections.last().unwrap().1;
    assert_eq!(requests[0].1["model"], "sonnet");
    assert_eq!(requests[2].1["subtype"], "set_permission_mode");
    drop(state);
    answer(
        &mut scenario,
        ids.iter().map(|id| (id.clone(), None)).collect(),
    );

    let summary = summary(&scenario);
    assert_eq!(
        (summary.selection, summary.selection_pending),
        (sonnet(), None)
    );
    scenario.host.tick().unwrap();
    assert_eq!(scenario.runner.0.lock().unwrap().selections.len(), 1);
}

#[test]
fn a_change_claude_refuses_keeps_the_previous_selection_and_carries_claude_text() {
    let mut scenario = queued_before_session();
    switch_to(&scenario, &sonnet());
    let ids = requested(&mut scenario);
    answer(
        &mut scenario,
        vec![
            (ids[0].clone(), Some("Model 'sonnet' not found")),
            (ids[1].clone(), None),
            (ids[2].clone(), None),
        ],
    );

    let summary = summary(&scenario);
    assert_eq!(
        (summary.selection, summary.selection_pending),
        (launched(), None)
    );
    let projected = serde_json::to_string(
        &scenario
            .ledger
            .agent_chat_projection_page(&AgentChatConversationId("conversation".into()), 0, 100)
            .unwrap()
            .events,
    )
    .unwrap();
    assert!(projected.contains(r#""state":"failed""#));
    assert!(projected.contains("Model 'sonnet' not found"));
}
