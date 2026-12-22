use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatReadLedger, AgentChatSelectionLedger,
    ConversationLedger, ConversationLinkLedger, GoalLedger, NormalizedSessionBatchLedger,
    PendingPermissionLedger, RunLifecycleFactLedger, TurnFollowReader,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatPromptDisposition, AgentChatProvider, AgentChatRunId,
    AgentChatSelectionSwitch, ContextPolicy, ConversationAttentionStatus,
    ConversationProcessingStatus, ConversationWorkStatus, DurableTurnPhase, GoalDispatchState,
    HostEpoch, ReceiptId,
};

#[path = "unswept_restart/support.rs"]
mod support;
use support::{OWNER, conversation, crash, left_running, permission, prompt, selection, start};

fn phase(ledger: &SqliteLedger, turn_id: &str) -> DurableTurnPhase {
    ledger.find_turn(turn_id).unwrap().unwrap().phase
}

#[test]
fn work_a_crashed_gentd_left_running_reads_interrupted_without_the_restart_sweep() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "chat");
    prompt(
        &ledger,
        "chat",
        "running",
        AgentChatPromptDisposition::Send,
        1,
    );
    let running = start(&ledger, AgentChatProvider::Codex);
    left_running(&ledger, &running);
    let queued = prompt(
        &ledger,
        "chat",
        "queued",
        AgentChatPromptDisposition::Queue,
        1,
    );
    let run = running.run_id.0.clone();
    crash(&ledger);

    assert_eq!(
        phase(&ledger, &running.message.turn_id),
        DurableTurnPhase::Interrupted
    );
    assert_eq!(
        phase(&ledger, &queued.message.turn_id),
        DurableTurnPhase::Active
    );
    assert_eq!(
        ledger
            .turn_follow_page("chat", &run, &running.message.turn_id, 0, 10)
            .unwrap()
            .turn
            .phase,
        DurableTurnPhase::Interrupted
    );
    let status = ledger.run_live_status(&run).unwrap().unwrap().status;
    assert_eq!(status.processing, ConversationProcessingStatus::Idle);
    assert_eq!(status.attention, ConversationAttentionStatus::Clear);
    assert_eq!(status.command_work, ConversationWorkStatus::None);
    assert_eq!(status.subagent_work, ConversationWorkStatus::None);
    assert_eq!(
        ledger
            .pending_permission(&AgentChatConversationId("chat".into()), &running.run_id)
            .unwrap(),
        None
    );
    let thread = ledger
        .read_conversation_thread_state("chat")
        .unwrap()
        .unwrap();
    assert_eq!(thread.last_assistant_text.as_deref(), Some("partial reply"));
    let goals = ledger.goal_turns("chat", 0).unwrap();
    assert_eq!(
        goals
            .iter()
            .map(|turn| (turn.phase, turn.dispatch))
            .collect::<Vec<_>>(),
        [
            (DurableTurnPhase::Interrupted, GoalDispatchState::Unprovable),
            (DurableTurnPhase::Active, GoalDispatchState::Pending),
        ]
    );
    ledger.quiesce_idle_owner(HostEpoch(2)).unwrap();
}

#[test]
fn a_new_permission_replaces_the_one_a_crashed_gentd_left_pending() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "chat");
    prompt(
        &ledger,
        "chat",
        "running",
        AgentChatPromptDisposition::Send,
        1,
    );
    let running = start(&ledger, AgentChatProvider::Codex);
    left_running(&ledger, &running);
    crash(&ledger);

    let next = permission(&running, "1", 2);
    ledger.save_pending_permission(&next).unwrap();
    assert_eq!(
        ledger
            .pending_permission(&AgentChatConversationId("chat".into()), &running.run_id)
            .unwrap(),
        Some(next)
    );
}

#[test]
fn a_provider_turn_left_running_on_an_earlier_run_neither_runs_nor_blocks_the_next_prompt() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "chat");
    let stale = ledger
        .start_provider_turn("chat", "run-chat", HostEpoch(1))
        .unwrap();
    crash(&ledger);

    assert_eq!(phase(&ledger, &stale), DurableTurnPhase::Interrupted);
    let thread = ledger
        .read_conversation_thread_state("chat")
        .unwrap()
        .unwrap();
    assert_eq!(thread.phase, Some(DurableTurnPhase::Interrupted));
    assert_eq!(
        ledger
            .read_agent_chat_summary("chat")
            .unwrap()
            .queue_delivery,
        None
    );
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch".into()),
            idempotency_key: "switch".into(),
            host_epoch: HostEpoch(2),
            conversation_id: AgentChatConversationId("chat".into()),
            parent_run_id: AgentChatRunId("run-chat".into()),
            run_id: AgentChatRunId("run-next".into()),
            selection: selection(AgentChatProvider::Claude),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    assert!(
        !ledger
            .read_agent_chat_summary("chat")
            .unwrap()
            .selection_applies_next_turn
    );
    let next = prompt(&ledger, "chat", "next", AgentChatPromptDisposition::Send, 2);
    let claimed = ledger
        .claim_agent_chat_prompt_dispatch(OWNER, HostEpoch(2), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(claimed.message.message_id, next.message.message_id);
    assert_eq!(
        phase(&ledger, &next.message.turn_id),
        DurableTurnPhase::Active
    );
}
