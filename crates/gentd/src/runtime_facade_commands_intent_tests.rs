use gent_ports::AgentChatPromptDispatchLedger;
use gent_protocol::{AgentChatIntentFrame, agent_chat_commands::CommandOutcome};
use gent_types::{
    AgentChatCommandIntent, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId,
    DurableTurnPhase, ReceiptId,
};

use super::{create, invoke, run_selection, runtime};
use crate::api::RuntimeApi;

fn applied(outcome: &CommandOutcome) -> (AgentChatCommandIntent, String, Option<String>) {
    match outcome {
        CommandOutcome::IntentApplied {
            intent,
            conversation_id,
            run_id,
        } => (
            *intent,
            conversation_id.0.clone(),
            run_id.as_ref().map(|run| run.0.clone()),
        ),
        other @ CommandOutcome::Delivered { .. } => panic!("{other:?}"),
    }
}

#[test]
fn selection_commands_switch_the_current_run_and_replay_their_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "select",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let effort = invoke(&runtime, "effort", Some(&conversation_id), "effort", "HIGH").unwrap();
    assert_eq!(applied(&effort).0, AgentChatCommandIntent::SelectEffort);
    assert_eq!(
        invoke(&runtime, "effort", Some(&conversation_id), "effort", "HIGH").unwrap(),
        effort
    );
    assert_eq!(
        run_selection(&runtime, &conversation_id).effort,
        AgentChatEffort::High
    );
    invoke(&runtime, "plan", Some(&conversation_id), "plan", "").unwrap();
    assert_eq!(
        run_selection(&runtime, &conversation_id).mode,
        AgentChatMode::Plan
    );
    invoke(&runtime, "mode", Some(&conversation_id), "mode", "ask").unwrap();
    assert_eq!(
        run_selection(&runtime, &conversation_id).mode,
        AgentChatMode::Ask
    );
    invoke(
        &runtime,
        "model",
        Some(&conversation_id),
        "model",
        "gpt-5.6-luna",
    )
    .unwrap();
    let luna = run_selection(&runtime, &conversation_id);
    assert_eq!(
        (luna.model.as_str(), luna.effort),
        ("gpt-5.6-luna", AgentChatEffort::Medium)
    );
    let clear = invoke(&runtime, "clear", Some(&conversation_id), "reset", "").unwrap();
    assert_eq!(applied(&clear).0, AgentChatCommandIntent::ClearContext);
    invoke(
        &runtime,
        "provider",
        Some(&conversation_id),
        "provider",
        "claude",
    )
    .unwrap();
    let claude = run_selection(&runtime, &conversation_id);
    assert_eq!(
        (claude.provider, claude.model.as_str()),
        (AgentChatProvider::Claude, "default")
    );
}

fn context_cleared(
    runtime: &crate::runtime_facade::RuntimeFacade,
    conversation_id: &gent_types::AgentChatConversationId,
    run_id: &str,
) -> Vec<Option<gent_types::ContextClearCommand>> {
    gent_ports::ConversationActivityLedger::read_conversation_activity_page(
        &runtime.transcript_import_ledger,
        &conversation_id.0,
        run_id,
        0,
        50,
    )
    .unwrap()
    .facts
    .into_iter()
    .filter_map(|fact| match fact {
        gent_types::ConversationActivityFact::ContextCleared { command, .. } => Some(command),
        _ => None,
    })
    .collect()
}

#[test]
fn a_typed_clear_names_its_command_and_a_clear_switch_does_not() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "cleared",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let typed = applied(&invoke(&runtime, "clear", Some(&conversation_id), "reset", "").unwrap());
    let typed_run = typed.2.unwrap();
    assert_eq!(
        context_cleared(&runtime, &conversation_id, &typed_run),
        vec![Some(gent_types::ContextClearCommand::Clear)]
    );
    let switched = runtime
        .agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
            account_id: None,
            request_id: AgentChatRequestId("clear-switch".into()),
            receipt_id: ReceiptId("clear-switch".into()),
            conversation_id: conversation_id.clone(),
            parent_run_id: gent_types::AgentChatRunId(typed_run),
            selection: run_selection(&runtime, &conversation_id),
            context_policy: gent_types::ContextPolicy::Clear,
        })
        .unwrap();
    let [AgentChatIntentFrame::Switched { run_id, .. }] = switched.as_slice() else {
        panic!("{switched:?}");
    };
    assert_eq!(
        context_cleared(&runtime, &conversation_id, &run_id.0),
        vec![None]
    );
}

#[test]
fn new_and_fork_commands_apply_their_gent_intents() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "intents",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let created = applied(&invoke(&runtime, "new", Some(&conversation_id), "new", "").unwrap());
    assert_eq!(created.0, AgentChatCommandIntent::CreateConversation);
    assert_ne!(created.1, conversation_id.0);
    let from_home = applied(&invoke(&runtime, "new-home", None, "new", "").unwrap());
    assert_ne!(from_home.1, created.1);
    assert_eq!(
        invoke(&runtime, "fork-empty", Some(&conversation_id), "fork", "")
            .unwrap_err()
            .code,
        "commandArgumentsInvalid"
    );
    let accepted = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("prompt".into()),
            receipt_id: ReceiptId("prompt".into()),
            conversation_id: conversation_id.clone(),
            text: "hello".into(),
            attachment_ids: Vec::new(),
        })
        .unwrap();
    let [AgentChatIntentFrame::Accepted { turn_id, .. }] = accepted.as_slice() else {
        panic!("{accepted:?}");
    };
    assert_eq!(
        invoke(&runtime, "fork-busy", Some(&conversation_id), "fork", "")
            .unwrap_err()
            .code,
        "commandBlockedByActiveTurn"
    );
    runtime
        .coordinator
        .transition_turn(
            turn_id,
            DurableTurnPhase::Active,
            DurableTurnPhase::Completed,
        )
        .unwrap();
    let forked = applied(&invoke(&runtime, "fork", Some(&conversation_id), "fork", "").unwrap());
    assert_eq!(forked.0, AgentChatCommandIntent::ForkConversation);
    assert_ne!(forked.1, conversation_id.0);
}

#[test]
fn goal_command_sets_a_budgeted_goal_and_replays_by_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "goals",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let goal = invoke(
        &runtime,
        "goal",
        Some(&conversation_id),
        "goal",
        "ship the release",
    )
    .unwrap();
    assert_eq!(
        applied(&goal),
        (
            AgentChatCommandIntent::Goal,
            conversation_id.0.clone(),
            None
        )
    );
    assert_eq!(
        invoke(
            &runtime,
            "goal",
            Some(&conversation_id),
            "goal",
            "ship the release"
        )
        .unwrap(),
        goal
    );
    assert_eq!(
        invoke(
            &runtime,
            "goal-budget-bad",
            Some(&conversation_id),
            "goal",
            "--budget lots ship"
        )
        .unwrap_err()
        .code,
        "commandArgumentsInvalid"
    );
    invoke(
        &runtime,
        "goal-budget",
        Some(&conversation_id),
        "goal",
        "--budget 1.5k ship with a budget",
    )
    .unwrap();
    let budgeted = runtime.goals.current(&conversation_id).unwrap();
    assert!(
        matches!(budgeted, gent_runtime::GoalResult::Goal(Some(goal)) if goal.token_budget == Some(1_500) && goal.objective == "ship with a budget")
    );
    invoke(
        &runtime,
        "goal-pause",
        Some(&conversation_id),
        "goal",
        "pause",
    )
    .unwrap();
    invoke(
        &runtime,
        "goal-pause",
        Some(&conversation_id),
        "goal",
        "pause",
    )
    .unwrap();
    assert_eq!(
        invoke(&runtime, "goal-empty", Some(&conversation_id), "goal", "")
            .unwrap_err()
            .code,
        "commandArgumentsInvalid"
    );
}

#[test]
fn a_mode_switch_mid_turn_keeps_turn_blocked_commands_blocked() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "busy",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let accepted = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendPrompt {
            request_id: AgentChatRequestId("prompt".into()),
            receipt_id: ReceiptId("prompt".into()),
            conversation_id: conversation_id.clone(),
            text: "hello".into(),
            attachment_ids: Vec::new(),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Accepted {
            run_id,
            message_id,
            receipt,
            ..
        },
    ] = accepted.as_slice()
    else {
        panic!("{accepted:?}");
    };
    let ledger = &runtime.transcript_import_ledger;
    let epoch = receipt.host_epoch;
    ledger
        .release_agent_chat_prompt_after_readiness(message_id, run_id, epoch)
        .unwrap();
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", epoch, AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(message_id, "daemon", epoch)
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(message_id, "daemon", epoch)
        .unwrap();
    invoke(&runtime, "mode", Some(&conversation_id), "mode", "ask").unwrap();
    assert_eq!(
        invoke(&runtime, "fork-busy", Some(&conversation_id), "fork", "")
            .unwrap_err()
            .code,
        "commandBlockedByActiveTurn"
    );
}

#[test]
fn commands_repeated_after_a_restart_return_their_outcome_and_apply_nothing_twice() {
    use gent_ports::{ConversationLedger, Ledger};
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = create(
        &runtime,
        directory.path(),
        "repeat",
        AgentChatProvider::Codex,
        "gpt-5.6",
    );
    let commands = [
        ("effort", "HIGH"),
        ("new", ""),
        ("reset", ""),
        ("provider", "claude"),
    ];
    let run = |(name, arguments): (&str, &str)| {
        invoke(&runtime, name, Some(&conversation_id), name, arguments).unwrap()
    };
    let first = commands.map(run);
    let ledger = &runtime.transcript_import_ledger;
    let stored = || {
        (
            ledger.list_conversations().unwrap(),
            run_selection(&runtime, &conversation_id),
        )
    };
    let before = stored();
    ledger.close_ingress(gent_types::HostEpoch(1)).unwrap();
    ledger.fence_and_open(gent_types::HostEpoch(1)).unwrap();
    assert_eq!(commands.map(run), first);
    assert_eq!(stored(), before);
    assert!(invoke(&runtime, "effort", Some(&conversation_id), "effort", "low").is_err());
}
