use gent_ports::{
    AgentChatConversationConfigLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatQueuedPromptLedger, AgentChatReadLedger, AgentChatRunContextReader,
    AgentChatSelectionLedger, AgentChatWorkspaceLedger, Ledger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationConfigRecord, AgentChatConversationCreate, AgentChatConversationId,
    AgentChatEffort, AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatProvider, AgentChatQueueDelivery, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, AgentChatSelectionSwitch, Containment, ContextPolicy,
    DurableTurnPhase, HostEpoch, ReceiptId, WorkspaceRecord,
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

fn haiku() -> AgentChatSelection {
    selection(
        AgentChatProvider::Claude,
        "haiku",
        AgentChatEffort::Low,
        AgentChatMode::Ask,
    )
}

fn conversation() -> (SqliteLedger, AgentChatConversationId) {
    conversation_with(haiku())
}

fn conversation_with(initial: AgentChatSelection) -> (SqliteLedger, AgentChatConversationId) {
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
                selection: initial,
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
    disposition: AgentChatPromptDisposition,
) -> AgentChatPromptSaved {
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            disposition,
            text: request.into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap()
}

fn release(ledger: &SqliteLedger, saved: &AgentChatPromptSaved, run_id: &AgentChatRunId) {
    ledger
        .release_agent_chat_prompt_after_readiness(&saved.message.message_id, run_id, EPOCH)
        .unwrap();
}

fn claim(ledger: &SqliteLedger, provider: AgentChatProvider) -> Option<AgentChatPromptSaved> {
    ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, EPOCH, provider)
        .unwrap()
}

fn start(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    ledger
        .begin_agent_chat_prompt_launch(&saved.message.message_id, DAEMON, EPOCH)
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(&saved.message.message_id, DAEMON, EPOCH)
        .unwrap();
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
    context_policy: ContextPolicy,
) -> AgentChatRunId {
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch-receipt".into()),
            idempotency_key: "switch-key".into(),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            parent_run_id: AgentChatRunId("run-1".into()),
            run_id: AgentChatRunId("run-2".into()),
            selection: next.clone(),
            context_policy,
        })
        .unwrap()
        .run_id
}

fn running_turn(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> AgentChatPromptSaved {
    let running = save(
        ledger,
        conversation_id,
        "running",
        AgentChatPromptDisposition::Send,
    );
    release(ledger, &running, &running.run_id);
    let claimed = claim(ledger, AgentChatProvider::Claude).unwrap();
    assert_eq!(claimed.message, running.message);
    start(ledger, &claimed);
    claimed
}

fn applies_next_turn(ledger: &SqliteLedger, conversation_id: &AgentChatConversationId) -> bool {
    ledger
        .read_agent_chat_summary(&conversation_id.0)
        .unwrap()
        .selection_applies_next_turn
}

#[test]
fn a_provider_change_mid_turn_is_accepted_and_starts_with_the_next_turn() {
    let changes = [selection(
        AgentChatProvider::Codex,
        "gpt-5.6-luna",
        AgentChatEffort::Low,
        AgentChatMode::Ask,
    )];
    for next in changes {
        let (ledger, conversation_id) = conversation();
        let running = running_turn(&ledger, &conversation_id);
        let queued_before = save(
            &ledger,
            &conversation_id,
            "queued-before",
            AgentChatPromptDisposition::Queue,
        );
        release(&ledger, &queued_before, &queued_before.run_id);
        let child = switch(&ledger, &conversation_id, &next, ContextPolicy::Preserve);
        let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
        assert_eq!(summary.selection, next);
        assert!(summary.selection_applies_next_turn, "{next:?}");
        assert_eq!(
            summary.selection_pending,
            Some(gent_types::AgentChatSelectionPending {
                reason: gent_types::AgentChatSelectionPendingReason::ProviderChange,
                running_selection: haiku(),
            })
        );
        assert_ne!(child, running.run_id);
        let queued_after = save(
            &ledger,
            &conversation_id,
            "queued-after",
            AgentChatPromptDisposition::Queue,
        );
        assert_eq!(queued_after.run_id, child);
        release(&ledger, &queued_after, &child);
        assert!(claim(&ledger, next.provider).is_none(), "{next:?}");
        assert!(
            claim(&ledger, AgentChatProvider::Claude).is_none(),
            "{next:?}"
        );

        finish(&ledger, &running);
        assert!(!applies_next_turn(&ledger, &conversation_id));
        let first = claim(&ledger, next.provider).unwrap();
        assert_eq!(first.message.message_id, queued_before.message.message_id);
        assert_eq!(first.run_id, child);
        start(&ledger, &first);
        finish(&ledger, &first);
        let second = claim(&ledger, next.provider).unwrap();
        assert_eq!(second.message.message_id, queued_after.message.message_id);
        assert_eq!(second.run_id, child);
        assert_eq!(
            ledger
                .read_agent_chat_detail(&conversation_id.0)
                .unwrap()
                .runs
                .last()
                .map(|run| (&run.run_id, &run.selection)),
            Some((&child.0, &next))
        );
    }
}

#[test]
fn a_clear_issued_mid_turn_freezes_no_history_for_the_next_turn() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let child = switch(&ledger, &conversation_id, &haiku(), ContextPolicy::Clear);
    let context = ledger
        .read_agent_chat_run_context(&conversation_id, &child)
        .unwrap();
    assert_eq!(
        (context.context_policy, context.context_through_ordinal),
        (ContextPolicy::Clear, 0)
    );
    finish(&ledger, &running);
    assert!(!applies_next_turn(&ledger, &conversation_id));
}

#[test]
fn containment_saved_mid_turn_is_accepted_for_the_next_launch() {
    let (ledger, conversation_id) = conversation();
    let _running = running_turn(&ledger, &conversation_id);
    ledger
        .save_conversation_config(&AgentChatConversationConfigRecord {
            conversation_id: conversation_id.clone(),
            revision: 1,
            system_prompt: None,
            append_system_prompt: false,
            max_turns: None,
            thinking_enabled: None,
            disallowed_tools: vec![],
            containment: Containment::Sandboxed,
        })
        .unwrap();
    assert_eq!(
        ledger
            .current_conversation_config(&conversation_id.0)
            .unwrap()
            .unwrap()
            .containment,
        Containment::Sandboxed
    );
}

fn luna() -> AgentChatSelection {
    selection(
        AgentChatProvider::Codex,
        "gpt-5.6-luna",
        AgentChatEffort::Low,
        AgentChatMode::Ask,
    )
}

fn queue(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    request: &str,
) -> AgentChatPromptSaved {
    let queued = save(
        ledger,
        conversation_id,
        request,
        AgentChatPromptDisposition::Queue,
    );
    release(ledger, &queued, &queued.run_id);
    queued
}

fn send_now(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    queued: &AgentChatPromptSaved,
) -> AgentChatRunId {
    ledger
        .steer_queued_agent_chat_prompt(
            &ReceiptId(format!("steer-{}", queued.message.message_id)),
            EPOCH,
            conversation_id,
            &queued.message.message_id,
        )
        .unwrap()
        .1
}

fn interrupt(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) {
    ledger
        .settle_agent_chat_prompt_terminal(
            &saved.message.message_id,
            DAEMON,
            EPOCH,
            DurableTurnPhase::Interrupted,
        )
        .unwrap();
}

fn claim_steer(ledger: &SqliteLedger, running: &AgentChatPromptSaved) -> Option<String> {
    ledger
        .claim_steered_agent_chat_prompt_for_turn(
            DAEMON,
            EPOCH,
            &running.run_id,
            &running.message.turn_id,
        )
        .unwrap()
        .map(|prompt| {
            assert_eq!(prompt.run_id, running.run_id);
            ledger
                .begin_agent_chat_prompt_launch(&prompt.message.message_id, DAEMON, EPOCH)
                .unwrap();
            prompt.message.message_id
        })
}

#[test]
fn queued_prompts_after_a_switch_join_the_running_turn_in_queue_order_exactly_once() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let carried = queue(&ledger, &conversation_id, "carried");
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    let later = queue(&ledger, &conversation_id, "later");
    assert_eq!(later.run_id, child);
    for expected in [&carried, &later] {
        let message_id = claim_steer(&ledger, &running).unwrap();
        assert_eq!(message_id, expected.message.message_id);
        ledger
            .deliver_steered_agent_chat_prompt(&message_id, DAEMON, EPOCH, &running.message.turn_id)
            .unwrap();
    }
    assert_eq!(claim_steer(&ledger, &running), None);
    finish(&ledger, &running);
    assert!(claim(&ledger, AgentChatProvider::Codex).is_none());
    assert!(claim(&ledger, AgentChatProvider::Claude).is_none());
}

#[test]
fn a_prompt_never_joins_a_running_turn_of_an_account_the_chat_has_left() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let account_id = ledger
        .add_provider_account(
            &ReceiptId("add".into()),
            EPOCH,
            AgentChatProvider::Claude,
            "Work",
        )
        .unwrap()
        .1
        .account_id;
    let carried = queue(&ledger, &conversation_id, "carried");
    let delivery = || {
        ledger
            .read_agent_chat_summary(&conversation_id.0)
            .unwrap()
            .queue_delivery
    };
    assert_eq!(delivery(), Some(AgentChatQueueDelivery::JoinTurn));
    let child = ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: Some(account_id.clone()),
            receipt_id: ReceiptId("switch-receipt".into()),
            idempotency_key: "switch-key".into(),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            parent_run_id: running.run_id.clone(),
            run_id: AgentChatRunId("run-2".into()),
            selection: haiku(),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap()
        .run_id;
    let later = queue(&ledger, &conversation_id, "later");
    assert_eq!(claim_steer(&ledger, &running), None);
    assert_eq!(delivery(), Some(AgentChatQueueDelivery::NextTurn));
    finish(&ledger, &running);
    for expected in [&carried, &later] {
        let next = claim(&ledger, AgentChatProvider::Claude).unwrap();
        assert_eq!(next.message.message_id, expected.message.message_id);
        assert_eq!(next.run_id, child);
        assert_eq!(
            ledger.run_provider_account(&next.run_id.0).unwrap(),
            Some(account_id.clone())
        );
        start(&ledger, &next);
        finish(&ledger, &next);
    }
}

#[test]
fn send_now_after_a_switch_interrupts_and_runs_first_on_the_new_selection() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let carried = queue(&ledger, &conversation_id, "carried");
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    let later = queue(&ledger, &conversation_id, "later");

    assert_eq!(send_now(&ledger, &conversation_id, &later), running.run_id);
    assert_eq!(claim_steer(&ledger, &running), None);
    interrupt(&ledger, &running);
    for expected in [&later, &carried] {
        let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
        assert_eq!(
            (next.message.message_id, next.run_id),
            (expected.message.message_id.clone(), child.clone())
        );
    }
    assert!(claim(&ledger, AgentChatProvider::Claude).is_none());
}

#[test]
fn send_now_after_a_switch_interrupts_the_running_turn_and_runs_on_the_new_selection() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    let queued = queue(&ledger, &conversation_id, "queued");
    assert_eq!(queued.run_id, child);
    let (_, run, turn) = ledger
        .steer_queued_agent_chat_prompt(
            &ReceiptId("send-now".into()),
            EPOCH,
            &conversation_id,
            &queued.message.message_id,
        )
        .unwrap();
    assert_eq!(run, running.run_id);
    assert_eq!(turn, Some(running.message.turn_id.clone()));

    assert_eq!(claim_steer(&ledger, &running), None);
    interrupt(&ledger, &running);
    let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (queued.message.message_id, child)
    );
    assert!(claim(&ledger, AgentChatProvider::Claude).is_none());
}

#[test]
fn a_new_steer_after_a_switch_interrupts_the_running_turn_and_runs_on_the_new_selection() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    let (saved, run, turn) = ledger
        .save_agent_chat_prompt_for_steer(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("steered-text".into()),
            receipt_id: ReceiptId("receipt-steered-text".into()),
            host_epoch: EPOCH,
            conversation_id: conversation_id.clone(),
            disposition: AgentChatPromptDisposition::Queue,
            text: "steered text".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    assert_eq!(run, running.run_id);
    assert_eq!(turn, Some(running.message.turn_id.clone()));
    release(&ledger, &saved, &saved.run_id);

    assert_eq!(claim_steer(&ledger, &running), None);
    interrupt(&ledger, &running);
    let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (saved.message.message_id, child)
    );
    assert!(claim(&ledger, AgentChatProvider::Claude).is_none());
}

#[test]
fn a_joined_prompt_returned_unconsumed_runs_on_the_new_selection() {
    let (ledger, conversation_id) = conversation();
    let running = running_turn(&ledger, &conversation_id);
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    let queued = queue(&ledger, &conversation_id, "queued");
    let message_id = claim_steer(&ledger, &running).unwrap();
    ledger
        .release_agent_chat_prompt_unstarted_launch(&message_id, DAEMON, EPOCH)
        .unwrap();
    assert!(claim(&ledger, AgentChatProvider::Codex).is_none());

    finish(&ledger, &running);
    let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (queued.message.message_id, child)
    );
}

fn claimed_parent_prompt_then_switch() -> (SqliteLedger, AgentChatPromptSaved, AgentChatRunId) {
    let (ledger, conversation_id) = conversation();
    let parent = save(
        &ledger,
        &conversation_id,
        "parent",
        AgentChatPromptDisposition::Send,
    );
    release(&ledger, &parent, &parent.run_id);
    let claimed = claim(&ledger, AgentChatProvider::Claude).unwrap();
    let child = switch(&ledger, &conversation_id, &luna(), ContextPolicy::Preserve);
    (ledger, claimed, child)
}

#[test]
fn a_prompt_claimed_when_a_switch_lands_launches_and_completes_on_its_own_run() {
    let (ledger, claimed, child) = claimed_parent_prompt_then_switch();
    let conversation_id = AgentChatConversationId(claimed.message.conversation_id.clone());
    let queued = queue(&ledger, &conversation_id, "queued");
    start(&ledger, &claimed);
    assert_eq!(claimed.run_id, AgentChatRunId("run-1".into()));
    assert!(claim(&ledger, AgentChatProvider::Codex).is_none());
    finish(&ledger, &claimed);
    let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (queued.message.message_id, child)
    );
}

#[test]
fn a_parent_prompt_released_before_launch_after_a_switch_runs_on_the_new_selection() {
    let (ledger, claimed, child) = claimed_parent_prompt_then_switch();
    ledger
        .release_agent_chat_prompt_claim(&claimed.message.message_id, DAEMON, EPOCH)
        .unwrap();
    let next = claim(&ledger, AgentChatProvider::Codex).unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (claimed.message.message_id, child)
    );
}

#[test]
fn a_parent_prompt_claimed_when_the_daemon_crashed_recovers_onto_the_new_selection() {
    let (ledger, claimed, child) = claimed_parent_prompt_then_switch();
    ledger.close_ingress(EPOCH).unwrap();
    ledger.fence_and_open(EPOCH).unwrap();
    let restarted = HostEpoch(2);
    let next = ledger
        .claim_agent_chat_prompt_dispatch("daemon-b", restarted, AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(
        (next.message.message_id, next.run_id),
        (claimed.message.message_id, child)
    );
}

#[test]
fn queue_delivery_follows_the_provider_of_the_running_turn_not_the_next_selection() {
    let claurst = selection(
        AgentChatProvider::Claurst,
        "qwen3-1-7b-q4-k-m",
        AgentChatEffort::Low,
        AgentChatMode::Ask,
    );
    let (ledger, conversation_id) = conversation();
    let delivery = |ledger: &SqliteLedger| {
        ledger
            .read_agent_chat_summary(&conversation_id.0)
            .unwrap()
            .queue_delivery
    };
    assert_eq!(delivery(&ledger), None);
    let running = running_turn(&ledger, &conversation_id);
    assert_eq!(delivery(&ledger), Some(AgentChatQueueDelivery::JoinTurn));
    switch(&ledger, &conversation_id, &claurst, ContextPolicy::Preserve);
    assert_eq!(delivery(&ledger), Some(AgentChatQueueDelivery::JoinTurn));
    finish(&ledger, &running);
    assert_eq!(delivery(&ledger), None);

    let (ledger, conversation_id) = conversation_with(claurst);
    let saved = save(
        &ledger,
        &conversation_id,
        "running",
        AgentChatPromptDisposition::Send,
    );
    release(&ledger, &saved, &saved.run_id);
    let claimed = claim(&ledger, AgentChatProvider::Claurst).unwrap();
    start(&ledger, &claimed);
    switch(&ledger, &conversation_id, &haiku(), ContextPolicy::Preserve);
    assert_eq!(
        ledger
            .read_agent_chat_summary(&conversation_id.0)
            .unwrap()
            .queue_delivery,
        Some(AgentChatQueueDelivery::NextTurn)
    );
    let wire =
        serde_json::to_value(ledger.read_agent_chat_summary(&conversation_id.0).unwrap()).unwrap();
    assert_eq!(wire["queueDelivery"], "nextTurn");
    let (idle, idle_id) = conversation();
    let wire = serde_json::to_value(idle.read_agent_chat_summary(&idle_id.0).unwrap()).unwrap();
    assert!(wire.get("queueDelivery").is_none());
}

fn context_cleared(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    run: &AgentChatRunId,
) -> Vec<gent_types::ConversationActivityFact> {
    use gent_ports::ConversationActivityLedger;
    ledger
        .read_conversation_activity_page(&conversation_id.0, &run.0, 0, 50)
        .unwrap()
        .facts
        .into_iter()
        .filter(|fact| {
            matches!(
                fact,
                gent_types::ConversationActivityFact::ContextCleared { .. }
            )
        })
        .collect()
}

#[test]
fn clearing_context_records_one_context_cleared_fact_on_the_new_run_and_a_switch_records_none() {
    let (ledger, conversation_id) = conversation();
    let kept = switch(&ledger, &conversation_id, &haiku(), ContextPolicy::Preserve);
    assert!(context_cleared(&ledger, &conversation_id, &kept).is_empty());
    let (ledger, conversation_id) = conversation();
    let cleared = switch(&ledger, &conversation_id, &haiku(), ContextPolicy::Clear);
    let facts = context_cleared(&ledger, &conversation_id, &cleared);
    assert_eq!(facts.len(), 1);
    assert_eq!(
        serde_json::to_value(&facts[0]).unwrap()["runId"],
        cleared.0.as_str()
    );
}
