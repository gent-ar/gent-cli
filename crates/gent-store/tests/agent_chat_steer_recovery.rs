use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger,
    AgentChatQueuedPromptLedger, AgentChatWorkspaceLedger, ConversationActivityLedger,
    ConversationLedger, Ledger, LedgerError,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, ConversationActivityFact,
    DurableTurnPhase, HostEpoch, ReceiptId, WorkspaceRecord,
};

const DAEMON: &str = "daemon-a";

fn ledger() -> (SqliteLedger, AgentChatConversationId) {
    ledger_at(SqliteLedger::in_memory().unwrap())
}

fn ledger_at(ledger: SqliteLedger) -> (SqliteLedger, AgentChatConversationId) {
    let conversation_id = AgentChatConversationId("conversation-1".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create-receipt".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId("run-1".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "haiku".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    (ledger, conversation_id)
}

fn prompt(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    request_id: &str,
    disposition: AgentChatPromptDisposition,
) -> AgentChatPromptSaved {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request_id.into()),
            receipt_id: ReceiptId(format!("receipt-{request_id}")),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            disposition,
            text: format!("prompt-{request_id}"),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(
            &saved.message.message_id,
            &saved.run_id,
            HostEpoch(1),
        )
        .unwrap();
    saved
}

fn active(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> AgentChatPromptSaved {
    let send = prompt(
        ledger,
        conversation_id,
        "send",
        AgentChatPromptDisposition::Send,
    );
    ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, HostEpoch(1), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    let id = &send.message.message_id;
    ledger
        .begin_agent_chat_prompt_launch(id, DAEMON, HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(id, DAEMON, HostEpoch(1))
        .unwrap();
    send
}

fn steer(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    receipt: &str,
    prompt: &AgentChatPromptSaved,
) -> Result<(gent_types::Receipt, AgentChatRunId, Option<String>), LedgerError> {
    ledger.steer_queued_agent_chat_prompt(
        &ReceiptId(receipt.into()),
        HostEpoch(1),
        conversation_id,
        &prompt.message.message_id,
    )
}

fn restart(ledger: &SqliteLedger) {
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
}

#[test]
fn a_send_now_accepted_but_never_written_is_delivered_exactly_once_after_a_restart() {
    let (ledger, conversation_id) = ledger();
    active(&ledger, &conversation_id);
    let queued = prompt(
        &ledger,
        &conversation_id,
        "queued",
        AgentChatPromptDisposition::Queue,
    );
    steer(&ledger, &conversation_id, "steer-1", &queued).unwrap();
    restart(&ledger);
    let delivered = ledger
        .claim_agent_chat_prompt_dispatch("daemon-b", HostEpoch(2), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(delivered.message.message_id, queued.message.message_id);
    assert!(
        ledger
            .claim_agent_chat_prompt_dispatch("daemon-b", HostEpoch(2), AgentChatProvider::Claude)
            .unwrap()
            .is_none()
    );
    assert_eq!(terminal_cause(&ledger, &queued), RecordedTerminal::Absent);
}

fn claim(ledger: &SqliteLedger, running: &AgentChatPromptSaved, epoch: u64) -> String {
    ledger
        .claim_steered_agent_chat_prompt_for_turn(
            DAEMON,
            HostEpoch(epoch),
            &running.run_id,
            &running.message.turn_id,
        )
        .unwrap()
        .unwrap()
        .message
        .message_id
}

fn join(ledger: &SqliteLedger, running: &AgentChatPromptSaved, epoch: u64) -> String {
    let message_id = claim(ledger, running, epoch);
    ledger
        .begin_agent_chat_prompt_launch(&message_id, DAEMON, HostEpoch(epoch))
        .unwrap();
    message_id
}

fn queue(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    names: &[&str],
) -> Vec<AgentChatPromptSaved> {
    names
        .iter()
        .map(|name| {
            prompt(
                ledger,
                conversation_id,
                name,
                AgentChatPromptDisposition::Queue,
            )
        })
        .collect()
}

fn claimed_after_restart(ledger: &SqliteLedger) -> Vec<AgentChatPromptSaved> {
    std::iter::from_fn(|| {
        ledger
            .claim_agent_chat_prompt_dispatch("daemon-b", HostEpoch(2), AgentChatProvider::Claude)
            .unwrap()
    })
    .collect()
}

#[test]
fn joined_prompts_that_may_have_been_written_end_with_the_turn_the_restart_cut() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(
        &ledger,
        &conversation_id,
        &["taken", "written", "claimed", "waiting"],
    );
    for _ in 0..2 {
        join(&ledger, &send, 1);
    }
    ledger
        .deliver_steered_agent_chat_prompt(
            &queued[0].message.message_id,
            DAEMON,
            HostEpoch(1),
            &send.message.turn_id,
        )
        .unwrap();
    claim(&ledger, &send, 1);
    restart(&ledger);
    let phase = |prompt: &AgentChatPromptSaved| {
        ledger
            .find_turn(&prompt.message.turn_id)
            .unwrap()
            .unwrap()
            .phase
    };
    assert_eq!(phase(&send), DurableTurnPhase::Interrupted);
    assert_eq!(phase(&queued[0]), DurableTurnPhase::Completed);
    assert_eq!(phase(&queued[1]), DurableTurnPhase::Completed);
    assert_eq!(phase(&queued[2]), DurableTurnPhase::Active);
    assert_eq!(
        settled_facts(&ledger, &conversation_id),
        [
            ("steered", queued[0].message.message_id.clone()),
            ("steered", queued[1].message.message_id.clone()),
        ]
    );
    assert!(
        ledger
            .has_pending_agent_chat_prompt_dispatch(AgentChatProvider::Claude)
            .unwrap()
    );
    let delivered = claimed_after_restart(&ledger);
    let identities = |prompts: &[AgentChatPromptSaved]| {
        prompts
            .iter()
            .map(|saved| (saved.receipt.receipt_id.clone(), saved.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(identities(&delivered), identities(&queued[2..]));
    assert_eq!(
        terminal_cause(&ledger, &queued[2]),
        RecordedTerminal::Absent
    );
}

#[test]
fn prompts_written_into_a_turn_that_ended_share_one_turn_the_restart_cut() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["stopped", "first", "second"]);
    for _ in &queued {
        join(&ledger, &send, 1);
    }
    cancel(&ledger, &conversation_id, &queued[0], 1);
    ledger
        .settle_agent_chat_prompt_terminal(
            &send.message.message_id,
            DAEMON,
            HostEpoch(1),
            DurableTurnPhase::Completed,
        )
        .unwrap();
    restart(&ledger);
    let phases = queued.iter().map(|prompt| {
        ledger
            .find_turn(&prompt.message.turn_id)
            .unwrap()
            .unwrap()
            .phase
    });
    assert_eq!(
        phases.collect::<Vec<_>>(),
        [
            DurableTurnPhase::Cancelled,
            DurableTurnPhase::Interrupted,
            DurableTurnPhase::Completed
        ]
    );
    assert_eq!(
        settled_facts(&ledger, &conversation_id),
        [
            ("canceled", queued[0].message.message_id.clone()),
            ("released", queued[1].message.message_id.clone()),
            ("steered", queued[2].message.message_id.clone())
        ]
    );
    assert!(claimed_after_restart(&ledger).is_empty());
}

#[test]
fn a_claimed_prompt_left_by_a_restart_joins_the_next_running_turn() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["first", "second"]);
    claim(&ledger, &send, 1);
    claim(&ledger, &send, 1);
    restart(&ledger);
    let next = ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, HostEpoch(2), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(next.message, queued[0].message);
    assert_eq!(join(&ledger, &next, 2), queued[1].message.message_id);
}

#[test]
fn stop_and_remove_before_a_restart_return_a_joined_prompt_instead_of_ending_it() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["removed", "stopped"]);
    join(&ledger, &send, 1);
    join(&ledger, &send, 1);
    cancel(&ledger, &conversation_id, &queued[0], 1);
    ledger
        .stop_agent_chat_conversation(
            &gent_types::Command {
                receipt_id: ReceiptId("stop".into()),
                idempotency_key: "stop".into(),
                host_epoch: HostEpoch(1),
                kind: "agentChatInterrupt".into(),
                payload: serde_json::json!({}),
            },
            &conversation_id,
        )
        .unwrap();
    restart(&ledger);
    assert!(claimed_after_restart(&ledger).is_empty());
    assert_eq!(
        settled_facts(&ledger, &conversation_id),
        [
            ("canceled", queued[0].message.message_id.clone()),
            ("withdrawn", queued[1].message.message_id.clone())
        ]
    );
}

fn cancel(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    prompt: &AgentChatPromptSaved,
    epoch: u64,
) {
    ledger
        .cancel_queued_agent_chat_prompt(
            &ReceiptId("remove".into()),
            HostEpoch(epoch),
            conversation_id,
            &prompt.message.message_id,
        )
        .unwrap();
}

fn settled_facts(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
) -> Vec<(&'static str, String)> {
    ledger
        .read_conversation_activity_page(
            &conversation_id.0,
            "run-1",
            0,
            gent_ports::MAX_CONVERSATION_ACTIVITY_PAGE_FACTS,
        )
        .unwrap()
        .facts
        .into_iter()
        .filter_map(|fact| match fact {
            ConversationActivityFact::PromptSteered { message_id, .. } => {
                Some(("steered", message_id))
            }
            ConversationActivityFact::PromptReleased { message_id, .. } => {
                Some(("released", message_id))
            }
            ConversationActivityFact::PromptCanceled { message_id, .. } => {
                Some(("canceled", message_id))
            }
            ConversationActivityFact::PromptWithdrawn { message_id, .. } => {
                Some(("withdrawn", message_id))
            }
            ConversationActivityFact::PromptSteerRejected { message_id, .. } => {
                Some(("rejected", message_id))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_full_disk_returns_only_the_joined_prompt_that_was_never_written() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["written", "claimed"]);
    join(&ledger, &send, 1);
    claim(&ledger, &send, 1);
    for prompt in [&queued[0], &queued[1], &send] {
        ledger
            .interrupt_agent_chat_prompt_for_storage(
                &prompt.message.message_id,
                DAEMON,
                HostEpoch(1),
            )
            .unwrap();
    }
    assert_eq!(
        settled_facts(&ledger, &conversation_id),
        [("steered", queued[0].message.message_id.clone())]
    );
    let next = ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, HostEpoch(1), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(next.message, queued[1].message);
}

#[test]
fn a_full_disk_ends_a_written_prompt_whose_turn_already_ended() {
    let (ledger, conversation_id) = ledger();
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["written"]);
    join(&ledger, &send, 1);
    ledger
        .settle_agent_chat_prompt_terminal(
            &send.message.message_id,
            DAEMON,
            HostEpoch(1),
            DurableTurnPhase::Completed,
        )
        .unwrap();
    ledger
        .interrupt_agent_chat_prompt_for_storage(
            &queued[0].message.message_id,
            DAEMON,
            HostEpoch(1),
        )
        .unwrap();
    let own = ledger
        .find_turn(&queued[0].message.turn_id)
        .unwrap()
        .unwrap();
    assert_eq!(own.phase, DurableTurnPhase::Interrupted);
}

#[test]
fn a_v37_ledger_ends_the_prompts_its_stop_left_unconfirmed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let (ledger, conversation_id) = ledger_at(SqliteLedger::open(&path).unwrap());
    let send = active(&ledger, &conversation_id);
    let queued = queue(&ledger, &conversation_id, &["stopped", "stranded"]);
    join(&ledger, &send, 1);
    join(&ledger, &send, 1);
    drop(ledger);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "UPDATE gent_schema SET identity = 'gent-fresh-schema-v37';
             UPDATE agent_chat_steer_targets SET state = 'rejected' WHERE message_id = '{0}';
             INSERT INTO conversation_activity_facts (conversation_id, run_id, host_epoch, cursor, payload)
             VALUES ('conversation-1', 'run-1', 1, (SELECT MAX(cursor) + 100 FROM conversation_activity_facts),
                     json_object('type', 'promptSteerRejected', 'conversationId', 'conversation-1', 'runId', 'run-1',
                                 'turnId', '{1}', 'hostEpoch', 1, 'cursor', 100, 'messageId', '{0}',
                                 'receiptId', 'receipt-stopped', 'reason', 'deliveryUnprovable'));",
            queued[0].message.message_id, send.message.turn_id
        ))
        .unwrap();
    let ledger = SqliteLedger::open(&path).unwrap();
    restart(&ledger);
    assert!(claimed_after_restart(&ledger).is_empty());
    assert!(
        settled_facts(&ledger, &conversation_id)
            .contains(&("steered", queued[1].message.message_id.clone()))
    );
    let withdrawn = ledger
        .agent_chat_projection_page(&conversation_id, 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.payload["activity"]["type"] == "promptWithdrawn")
        .map(|event| event.payload["activity"]["text"].clone())
        .collect::<Vec<_>>();
    assert_eq!(withdrawn, ["prompt-stopped"]);
}

#[path = "support/terminal_cause.rs"]
mod terminal_cause_support;
use terminal_cause_support::{RecordedTerminal, terminal_cause};
