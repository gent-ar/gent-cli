use gent_ports::ConversationActivityLedger;
use gent_protocol::AgentChatSteerPrompt;
use gent_types::{ConversationActivityFact, DurableTurnPhase, TurnPhase, TurnTerminalCause};

use super::*;
use crate::agent_chat_intent_error::AgentChatIntentError;

fn targeted(
    h: &Harness,
    receipt: &str,
    message: &AgentChatPromptSaved,
    run: &str,
    turn: &str,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    h.runtime
        .agent_chat_intent(AgentChatIntentFrame::SteerQueuedPromptForTurn {
            request_id: AgentChatRequestId(format!("request-{receipt}")),
            receipt_id: ReceiptId(receipt.into()),
            conversation_id: h.conversation_id.clone(),
            message_id: message.message.message_id.clone(),
            expected_run_id: AgentChatRunId(run.into()),
            expected_turn_id: turn.into(),
        })
}

fn atomic(
    h: &Harness,
    receipt: &str,
    turn: &str,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    h.runtime
        .agent_chat_intent(AgentChatIntentFrame::SteerPromptForTurn(
            AgentChatSteerPrompt {
                request_id: AgentChatRequestId(format!("request-{receipt}")),
                receipt_id: ReceiptId(receipt.into()),
                conversation_id: h.conversation_id.clone(),
                expected_run_id: h.run_id.clone(),
                expected_turn_id: turn.into(),
                text: "steer now".into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            },
        ))
}

fn status_turn(h: &Harness) -> String {
    let status = h.runtime.conversation_status(&h.conversation_id.0).unwrap();
    let [run] = status.runs.as_slice() else {
        panic!("one run is expected: {status:?}")
    };
    run.active_turn_id
        .clone()
        .expect("the status read shows the running turn")
}

fn settle(h: &Harness, active: &AgentChatPromptSaved, phase: DurableTurnPhase) {
    h.ledger
        .settle_agent_chat_prompt_terminal(
            &active.message.message_id,
            "daemon",
            HostEpoch(1),
            phase,
        )
        .unwrap();
}

fn next_turns(h: &Harness) -> Vec<String> {
    std::iter::from_fn(|| {
        h.ledger
            .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Claurst)
            .unwrap()
            .map(|saved| saved.message.message_id)
    })
    .collect()
}

fn facts(h: &Harness) -> Vec<ConversationActivityFact> {
    h.ledger
        .read_conversation_activity_page(&h.conversation_id.0, &h.run_id.0, 0, 50)
        .unwrap()
        .facts
}

fn steer_rejected(h: &Harness) -> bool {
    facts(h)
        .iter()
        .any(|fact| matches!(fact, ConversationActivityFact::PromptSteerRejected { .. }))
}

fn goal_status(h: &Harness) -> (GoalStatus, GoalStatusReason) {
    let goal = h
        .ledger
        .current_goal(&h.conversation_id.0)
        .unwrap()
        .unwrap();
    (goal.status, goal.reason)
}

#[tokio::test]
async fn a_claurst_steer_interrupts_without_pausing_the_goal_while_a_user_stop_pauses_it() {
    let h = harness().await;
    set_goal(&h.ledger, &h.conversation_id);
    let active = running(&h.ledger, &h.conversation_id);
    let queued = prompt(
        &h.ledger,
        &h.conversation_id,
        "queued",
        AgentChatPromptDisposition::Queue,
    );
    let steered = h
        .runtime
        .agent_chat_intent(AgentChatIntentFrame::SteerQueuedPrompt {
            request_id: AgentChatRequestId("steer".into()),
            receipt_id: ReceiptId("steer-receipt".into()),
            conversation_id: h.conversation_id.clone(),
            message_id: queued.message.message_id.clone(),
        })
        .unwrap();
    assert!(matches!(
        steered.as_slice(),
        [AgentChatIntentFrame::QueuedPromptSteered { .. }]
    ));
    assert_eq!(
        h.interrupted().await,
        vec![format!("{}/{}", h.run_id.0, active.message.turn_id)]
    );
    assert_eq!(goal_status(&h).0, GoalStatus::Active);
    settle(&h, &active, DurableTurnPhase::Interrupted);
    assert_eq!(
        terminal_fact(&h.ledger, &h.conversation_id.0, &h.run_id.0),
        Some((TurnPhase::Interrupted, Some(TurnTerminalCause::Steered)))
    );
    h.runtime
        .agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId("stop".into()),
            receipt_id: ReceiptId("stop-receipt".into()),
            conversation_id: h.conversation_id.clone(),
            run_id: h.run_id.clone(),
            expected_turn_id: None,
        })
        .unwrap();
    assert_eq!(
        goal_status(&h),
        (GoalStatus::Paused, GoalStatusReason::UserStopped)
    );
}

#[tokio::test]
async fn targeted_claurst_steer_interrupts_the_turn_as_steered_and_runs_next_ahead_of_the_queue() {
    let h = harness().await;
    set_goal(&h.ledger, &h.conversation_id);
    let active = running(&h.ledger, &h.conversation_id);
    let queue = |key| {
        prompt(
            &h.ledger,
            &h.conversation_id,
            key,
            AgentChatPromptDisposition::Queue,
        )
    };
    let (earlier, steered, later) = (queue("earlier"), queue("steered"), queue("later"));
    let turn = status_turn(&h);
    assert_eq!(turn, active.message.turn_id);

    let reply = targeted(&h, "steer", &steered, &h.run_id.0, &turn).unwrap();
    assert!(matches!(
        reply.as_slice(),
        [AgentChatIntentFrame::QueuedPromptSteered { receipt, message_id, .. }]
            if receipt.receipt_id.0 == "steer" && message_id == &steered.message.message_id
    ));
    let retried = targeted(&h, "steer", &steered, &h.run_id.0, &turn).unwrap();
    assert!(matches!(
        retried.as_slice(),
        [AgentChatIntentFrame::QueuedPromptSteered { receipt, .. }] if receipt.receipt_id.0 == "steer"
    ));
    assert_eq!(h.interrupted().await, [format!("{}/{turn}", h.run_id.0)]);
    assert_eq!(goal_status(&h).0, GoalStatus::Active);

    settle(&h, &active, DurableTurnPhase::Interrupted);
    assert_eq!(
        terminal_fact(&h.ledger, &h.conversation_id.0, &h.run_id.0),
        Some((TurnPhase::Interrupted, Some(TurnTerminalCause::Steered)))
    );
    assert!(!steer_rejected(&h));
    assert_eq!(
        next_turns(&h),
        [steered, earlier, later].map(|saved| saved.message.message_id)
    );
}

#[tokio::test]
async fn atomic_claurst_steer_runs_next_even_when_the_turn_ends_before_the_interrupt_lands() {
    let h = harness().await;
    let active = running(&h.ledger, &h.conversation_id);
    let turn = active.message.turn_id.clone();
    let earlier = prompt(
        &h.ledger,
        &h.conversation_id,
        "earlier",
        AgentChatPromptDisposition::Queue,
    );

    let reply = atomic(&h, "atomic", &turn).unwrap();
    let [
        AgentChatIntentFrame::Accepted {
            message_id,
            run_id,
            receipt,
            ..
        },
    ] = reply.as_slice()
    else {
        panic!("atomic steer must be accepted: {reply:?}")
    };
    assert_eq!(
        (run_id, receipt.receipt_id.0.as_str()),
        (&h.run_id, "atomic")
    );
    assert!(matches!(
        atomic(&h, "atomic", &turn).unwrap().as_slice(),
        [AgentChatIntentFrame::Accepted { message_id: replayed, .. }] if replayed == message_id
    ));
    assert_eq!(h.interrupted().await[0], format!("{}/{turn}", h.run_id.0));

    settle(&h, &active, DurableTurnPhase::Completed);
    assert!(!steer_rejected(&h));
    h.ledger
        .release_agent_chat_prompt_after_readiness(message_id, &h.run_id, HostEpoch(1))
        .unwrap();
    assert_eq!(
        next_turns(&h),
        [message_id.clone(), earlier.message.message_id.clone()]
    );

    let reply = atomic(&h, "after-end", &turn).unwrap();
    let [AgentChatIntentFrame::Accepted { message_id, .. }] = reply.as_slice() else {
        panic!("text steered after the turn ended must be accepted: {reply:?}")
    };
    h.ledger
        .release_agent_chat_prompt_after_readiness(message_id, &h.run_id, HostEpoch(1))
        .unwrap();
    assert_eq!(next_turns(&h), std::slice::from_ref(message_id));
}

fn steer_requests(h: &Harness) -> usize {
    facts(h)
        .iter()
        .filter(|fact| matches!(fact, ConversationActivityFact::PromptSteerRequested { .. }))
        .count()
}

fn queued(h: &Harness, key: &str) -> AgentChatPromptSaved {
    prompt(
        &h.ledger,
        &h.conversation_id,
        key,
        AgentChatPromptDisposition::Queue,
    )
}

#[tokio::test]
async fn a_stale_expected_turn_or_run_still_interrupts_the_turn_that_is_running() {
    for (run, turn) in [
        (None, "not-the-turn"),
        (Some("not-the-run"), "not-the-turn"),
    ] {
        let h = harness().await;
        let active = running(&h.ledger, &h.conversation_id);
        let pressed = queued(&h, "pressed");
        targeted(&h, "steer", &pressed, run.unwrap_or(&h.run_id.0), turn).unwrap();
        assert_eq!(
            h.interrupted().await,
            [format!("{}/{}", h.run_id.0, active.message.turn_id)]
        );
        settle(&h, &active, DurableTurnPhase::Interrupted);
        assert_eq!(
            next_turns(&h),
            std::slice::from_ref(&pressed.message.message_id)
        );
    }
}

#[tokio::test]
async fn send_now_naming_the_prompts_own_turn_while_nothing_runs_never_interrupts_that_turn() {
    let h = harness().await;
    let ended = running(&h.ledger, &h.conversation_id);
    settle(&h, &ended, DurableTurnPhase::Completed);
    let earlier = queued(&h, "earlier");
    let pressed = queued(&h, "pressed");

    let reply = targeted(&h, "steer", &pressed, &h.run_id.0, &pressed.message.turn_id).unwrap();
    assert!(matches!(
        reply.as_slice(),
        [AgentChatIntentFrame::QueuedPromptSteered { message_id, .. }]
            if message_id == &pressed.message.message_id
    ));
    assert_eq!(steer_requests(&h), 1);
    assert_eq!(
        next_turns(&h),
        [&pressed, &earlier].map(|saved| saved.message.message_id.clone())
    );

    targeted(
        &h,
        "steer-again",
        &pressed,
        &h.run_id.0,
        &pressed.message.turn_id,
    )
    .unwrap();
    h.ledger
        .begin_agent_chat_prompt_launch(&pressed.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    h.ledger
        .confirm_agent_chat_prompt_started(&pressed.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    settle(&h, &pressed, DurableTurnPhase::Completed);
    assert!(facts(&h).iter().all(|fact| !matches!(
        fact,
        ConversationActivityFact::Terminal { cause: Some(_), .. }
    )));
    assert_eq!(steer_requests(&h), 1);
    assert!(h.interrupts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_repeated_receipt_that_names_another_target_is_answered_again_and_changes_nothing() {
    let h = harness().await;
    let active = running(&h.ledger, &h.conversation_id);
    let pressed = queued(&h, "pressed");
    let own_turn = pressed.message.turn_id.clone();
    let press = |run: &str, turn: &str| {
        let reply = targeted(&h, "steer", &pressed, run, turn).unwrap();
        let [AgentChatIntentFrame::QueuedPromptSteered { receipt, .. }] = reply.as_slice() else {
            panic!("send now must be accepted: {reply:?}")
        };
        receipt.clone()
    };
    let receipt = press(&h.run_id.0, &active.message.turn_id);
    assert_eq!(press(&h.run_id.0, "newer-turn"), receipt);
    assert_eq!(press("newer-run", "newer-turn"), receipt);
    let interrupts = h.interrupted().await;
    settle(&h, &active, DurableTurnPhase::Interrupted);
    assert_eq!(press(&h.run_id.0, &own_turn), receipt);

    assert_eq!(
        interrupts,
        [format!("{}/{}", h.run_id.0, active.message.turn_id)]
    );
    assert_eq!(*h.interrupts.lock().unwrap(), interrupts);
    assert_eq!(steer_requests(&h), 1);
    assert_eq!(
        next_turns(&h),
        std::slice::from_ref(&pressed.message.message_id)
    );
}

#[tokio::test]
async fn a_repeated_text_steer_that_names_another_turn_returns_the_saved_prompt() {
    let h = harness().await;
    let active = running(&h.ledger, &h.conversation_id);
    let steer = |turn: &str| {
        let reply = atomic(&h, "atomic", turn).unwrap();
        let [AgentChatIntentFrame::Accepted { message_id, .. }] = reply.as_slice() else {
            panic!("text steer must be accepted: {reply:?}")
        };
        message_id.clone()
    };
    let message_id = steer(&active.message.turn_id);
    assert_eq!(steer("newer-turn"), message_id);
    assert_eq!(steer_requests(&h), 1);
    assert_eq!(
        h.interrupted().await,
        [format!("{}/{}", h.run_id.0, active.message.turn_id)]
    );
}

fn switch_mid_turn(h: &Harness) -> AgentChatRunId {
    let switched = h
        .runtime
        .agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
            account_id: None,
            request_id: AgentChatRequestId("switch".into()),
            receipt_id: ReceiptId("switch-receipt".into()),
            conversation_id: h.conversation_id.clone(),
            parent_run_id: h.run_id.clone(),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claurst,
                model: "qwen3-1-7b-q4-k-m".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Ask,
            },
            context_policy: gent_types::ContextPolicy::Clear,
        })
        .unwrap();
    let [AgentChatIntentFrame::Switched { run_id, .. }] = switched.as_slice() else {
        panic!("a mid-turn switch must be accepted")
    };
    assert_ne!(run_id, &h.run_id);
    run_id.clone()
}

async fn interrupt_over_ipc(h: &Harness, key: &str, run_id: &AgentChatRunId) -> serde_json::Value {
    let (mut reader, mut writer) = tokio::io::duplex(8192);
    let request = serde_json::to_value(AgentChatIntentFrame::Interrupt {
        request_id: AgentChatRequestId(key.into()),
        receipt_id: ReceiptId(format!("{key}-receipt")),
        conversation_id: h.conversation_id.clone(),
        run_id: run_id.clone(),
        expected_turn_id: None,
    })
    .unwrap();
    let capabilities =
        gent_types::CapabilitySet(vec![gent_protocol::AGENT_CHAT_INTENTS_CAPABILITY.into()]);
    assert!(
        crate::agent_chat_transport::dispatch_port(
            &mut writer,
            &h.runtime,
            &capabilities,
            &request
        )
        .await
        .unwrap()
    );
    gent_protocol::read_json_frame::<_, serde_json::Value>(&mut reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn stopping_either_run_after_a_mid_turn_switch_stops_the_running_turn_over_ipc() {
    let h = harness().await;
    running(&h.ledger, &h.conversation_id);
    let current = switch_mid_turn(&h);
    for (key, requested) in [("stop-current", &current), ("stop-running", &h.run_id)] {
        let reply = interrupt_over_ipc(&h, key, requested).await;
        assert_eq!(reply["type"], "interrupted", "{reply}");
        assert_eq!(reply["body"]["runId"], requested.0.as_str());
    }
    assert_eq!(
        h.interrupted().await,
        vec![h.run_id.0.clone(), h.run_id.0.clone()]
    );
}

#[tokio::test]
async fn send_now_after_a_mid_turn_switch_interrupts_the_running_turn() {
    let h = harness().await;
    let active = running(&h.ledger, &h.conversation_id);
    switch_mid_turn(&h);
    let queued = prompt(
        &h.ledger,
        &h.conversation_id,
        "queued",
        AgentChatPromptDisposition::Queue,
    );
    let steered = h
        .runtime
        .agent_chat_intent(AgentChatIntentFrame::SteerQueuedPrompt {
            request_id: AgentChatRequestId("steer".into()),
            receipt_id: ReceiptId("steer-receipt".into()),
            conversation_id: h.conversation_id.clone(),
            message_id: queued.message.message_id.clone(),
        })
        .unwrap();
    assert!(matches!(
        steered.as_slice(),
        [AgentChatIntentFrame::QueuedPromptSteered { .. }]
    ));
    assert_eq!(
        h.interrupted().await,
        vec![format!("{}/{}", h.run_id.0, active.message.turn_id)]
    );
}
