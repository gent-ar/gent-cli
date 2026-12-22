use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatReadLedger,
    AgentChatSelectionLedger, AgentChatWorkspaceLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, AgentChatSelectionApplication,
    AgentChatSelectionPending, AgentChatSelectionPendingReason, AgentChatSelectionSettlement,
    AgentChatSelectionSwitch, ContextPolicy, DurableTurnPhase, HostEpoch, ReceiptId,
    WorkspaceRecord,
};

const EPOCH: HostEpoch = HostEpoch(1);
const DAEMON: &str = "daemon-a";

fn selection(
    provider: AgentChatProvider,
    model: &str,
    effort: AgentChatEffort,
    mode: AgentChatMode,
) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: model.into(),
        effort,
        mode,
    }
}

fn conversation(initial: &AgentChatSelection) -> (SqliteLedger, AgentChatConversationId) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation_id = AgentChatConversationId("conversation-1".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create-receipt".into()),
                idempotency_key: "create-key".into(),
                host_epoch: EPOCH,
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId("run-1".into()),
                selection: initial.clone(),
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    (ledger, conversation_id)
}

fn save(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    request: &str,
) -> AgentChatPromptSaved {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: request.into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(&saved.message.message_id, &saved.run_id, EPOCH)
        .unwrap();
    saved
}

fn running_turn(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    provider: AgentChatProvider,
) -> AgentChatPromptSaved {
    save(ledger, conversation_id, "running");
    let claimed = ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, EPOCH, provider)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(&claimed.message.message_id, DAEMON, EPOCH)
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(&claimed.message.message_id, DAEMON, EPOCH)
        .unwrap();
    claimed
}

fn finish(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    ledger
        .settle_agent_chat_prompt_terminal(
            &saved.message.message_id,
            DAEMON,
            EPOCH,
            DurableTurnPhase::Completed,
        )
        .unwrap();
}

fn switch(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    next: &AgentChatSelection,
    key: &str,
) -> AgentChatRunId {
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId(format!("receipt-{key}")),
            idempotency_key: key.into(),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            parent_run_id: AgentChatRunId("run-1".into()),
            run_id: AgentChatRunId(format!("child-{key}")),
            selection: next.clone(),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap()
        .run_id
}

fn settle(
    ledger: &SqliteLedger,
    running: &AgentChatPromptSaved,
    attempted: &AgentChatSelection,
    previous: &AgentChatSelection,
    outcome: AgentChatSelectionApplication,
) {
    ledger
        .settle_agent_chat_selection(&AgentChatSelectionSettlement {
            settlement_id: "settlement-1".into(),
            conversation_id: running.message.conversation_id.clone(),
            run_id: running.run_id.0.clone(),
            turn_id: running.message.turn_id.clone(),
            host_epoch: EPOCH,
            attempted: attempted.clone(),
            previous: previous.clone(),
            outcome,
            provider_message: (outcome == AgentChatSelectionApplication::Failed)
                .then(|| "Model 'x' not found".to_owned()),
        })
        .unwrap();
}

fn haiku() -> AgentChatSelection {
    selection(
        AgentChatProvider::Claude,
        "haiku",
        AgentChatEffort::Low,
        AgentChatMode::Agent,
    )
}

fn pending(reason: AgentChatSelectionPendingReason) -> Option<AgentChatSelectionPending> {
    Some(AgentChatSelectionPending {
        reason,
        running_selection: haiku(),
    })
}

#[test]
fn a_claude_change_mid_turn_updates_the_running_run_and_is_applying_until_claude_confirms_it() {
    for next in [
        selection(
            AgentChatProvider::Claude,
            "sonnet",
            AgentChatEffort::Low,
            AgentChatMode::Agent,
        ),
        selection(
            AgentChatProvider::Claude,
            "haiku",
            AgentChatEffort::High,
            AgentChatMode::Agent,
        ),
        selection(
            AgentChatProvider::Claude,
            "haiku",
            AgentChatEffort::Low,
            AgentChatMode::Plan,
        ),
    ] {
        let (ledger, conversation_id) = conversation(&haiku());
        let running = running_turn(&ledger, &conversation_id, AgentChatProvider::Claude);
        assert_eq!(
            switch(&ledger, &conversation_id, &next, "switch"),
            running.run_id
        );
        let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
        assert_eq!(summary.selection, next);
        assert_eq!(
            summary.selection_pending,
            pending(AgentChatSelectionPendingReason::Applying)
        );
        assert!(!summary.selection_applies_next_turn);
        assert_eq!(
            save(&ledger, &conversation_id, "after").run_id,
            running.run_id
        );

        settle(
            &ledger,
            &running,
            &next,
            &haiku(),
            AgentChatSelectionApplication::Applied,
        );
        let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
        assert_eq!((summary.selection, summary.selection_pending), (next, None));
    }
}

#[test]
fn a_change_claude_refuses_restores_the_previous_selection() {
    let (ledger, conversation_id) = conversation(&haiku());
    let running = running_turn(&ledger, &conversation_id, AgentChatProvider::Claude);
    let next = selection(
        AgentChatProvider::Claude,
        "no-such-model",
        AgentChatEffort::Low,
        AgentChatMode::Agent,
    );
    switch(&ledger, &conversation_id, &next, "switch");
    settle(
        &ledger,
        &running,
        &next,
        &haiku(),
        AgentChatSelectionApplication::Failed,
    );
    let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
    assert_eq!(
        (summary.selection, summary.selection_pending),
        (haiku(), None)
    );
}

#[test]
fn a_codex_mode_change_mid_turn_is_pending_for_the_next_turn_and_clears_when_the_turn_ends() {
    let codex = selection(
        AgentChatProvider::Codex,
        "gpt-5.6-luna",
        AgentChatEffort::Low,
        AgentChatMode::Agent,
    );
    let (ledger, conversation_id) = conversation(&codex);
    let running = running_turn(&ledger, &conversation_id, AgentChatProvider::Codex);
    let plan = AgentChatSelection {
        mode: AgentChatMode::Plan,
        ..codex.clone()
    };
    assert_eq!(
        switch(&ledger, &conversation_id, &plan, "switch"),
        running.run_id
    );
    let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
    assert_eq!(
        summary.selection_pending,
        Some(AgentChatSelectionPending {
            reason: AgentChatSelectionPendingReason::ProviderAppliesNextTurn,
            running_selection: codex,
        })
    );
    assert!(summary.selection_applies_next_turn);
    finish(&ledger, &running);
    let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
    assert_eq!((summary.selection, summary.selection_pending), (plan, None));
}

#[test]
fn a_change_while_idle_is_applied_at_once_and_switching_to_the_same_selection_still_starts_a_fresh_run()
 {
    let (ledger, conversation_id) = conversation(&haiku());
    let sonnet = AgentChatSelection {
        model: "sonnet".into(),
        ..haiku()
    };
    assert_eq!(
        switch(&ledger, &conversation_id, &sonnet, "first").0,
        "run-1"
    );
    let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
    assert_eq!(
        (summary.selection, summary.selection_pending),
        (sonnet.clone(), None)
    );
    assert_eq!(
        switch(&ledger, &conversation_id, &sonnet, "again").0,
        "child-again"
    );
}
