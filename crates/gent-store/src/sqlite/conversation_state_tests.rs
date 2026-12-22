use gent_ports::{
    AgentChatArchiveLedger, AgentChatProjectionLedger, AgentChatPromptDispatchLedger,
    AgentChatPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger, ConversationLedger,
};
use gent_types::*;

use super::*;

const NOW: u64 = 1_900_000_000_000;
const LATER: u64 = 4_000_000_000_000;

fn conversation() -> AgentChatConversationId {
    AgentChatConversationId("conversation".into())
}

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation(),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "state-fixture".into(),
                canonical_path: "/workspace/state-fixture".into(),
            },
        )
        .unwrap();
    ledger
}

fn try_change(
    ledger: &SqliteLedger,
    receipt: &str,
    change: &Change,
) -> Result<(Receipt, AgentChatConversationState), LedgerError> {
    ledger.change_conversation_state(
        &ReceiptId(receipt.into()),
        HostEpoch(1),
        &conversation(),
        change,
        NOW,
    )
}

fn change(ledger: &SqliteLedger, receipt: &str, change: &Change) -> AgentChatConversationState {
    try_change(ledger, receipt, change).unwrap().1
}

fn state(ledger: &SqliteLedger) -> AgentChatConversationState {
    ledger
        .read_agent_chat_summary("conversation")
        .unwrap()
        .state
}

fn visit(ledger: &SqliteLedger, through: u64, opened: bool) -> AgentChatConversationState {
    ledger
        .visit_conversation(HostEpoch(1), &conversation(), through, opened)
        .unwrap()
}

fn prompt(ledger: &SqliteLedger, key: &str) -> Result<AgentChatPromptSaved, LedgerError> {
    ledger.save_agent_chat_prompt(&AgentChatPromptCreate {
        request_id: AgentChatRequestId(key.into()),
        receipt_id: ReceiptId(key.into()),
        host_epoch: HostEpoch(1),
        conversation_id: conversation(),
        disposition: AgentChatPromptDisposition::Send,
        text: "hello".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    })
}

fn started(ledger: &SqliteLedger, key: &str) -> AgentChatPromptSaved {
    let saved = prompt(ledger, key).unwrap();
    let message = &saved.message.message_id;
    ledger
        .release_agent_chat_prompt_after_readiness(message, &saved.run_id, HostEpoch(1))
        .unwrap();
    ledger
        .claim_agent_chat_prompt_dispatch("host", HostEpoch(1), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(message, "host", HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(message, "host", HostEpoch(1))
        .unwrap();
    saved
}

fn settle(ledger: &SqliteLedger, saved: &AgentChatPromptSaved, phase: DurableTurnPhase) {
    ledger
        .settle_agent_chat_prompt_terminal(&saved.message.message_id, "host", HostEpoch(1), phase)
        .unwrap();
}

fn summaries(ledger: &SqliteLedger) -> Vec<u64> {
    ledger
        .agent_chat_projection_page(&conversation(), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == "summary")
        .map(|event| event.cursor)
        .collect()
}

fn updated_at(ledger: &SqliteLedger) -> u64 {
    ledger
        .read_agent_chat_summary("conversation")
        .unwrap()
        .updated_at_unix_ms
}

#[test]
fn a_change_is_idempotent_by_receipt_and_reaches_followers_once() {
    let ledger = ledger();
    let before = summaries(&ledger).len();
    let (receipt, pinned) = try_change(&ledger, "pin", &Change::Pin).unwrap();
    assert_eq!(pinned.pinned_at_unix_ms, Some(NOW));
    assert_eq!(
        try_change(&ledger, "pin", &Change::Pin).unwrap(),
        (receipt, pinned.clone())
    );
    assert_eq!(state(&ledger), pinned);
    assert_eq!(summaries(&ledger).len(), before + 1);
    assert!(matches!(
        try_change(&ledger, "pin", &Change::Unpin),
        Err(LedgerError::Invariant(_))
    ));
    assert_eq!(
        change(&ledger, "unpin", &Change::Unpin),
        AgentChatConversationState::default()
    );
}

#[test]
fn a_state_change_does_not_reorder_the_conversation_list() {
    let ledger = ledger();
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_chat_conversations SET updated_at_unix_ms = 7",
            [],
        )
        .unwrap();
    change(&ledger, "pin", &Change::Pin);
    assert_eq!(updated_at(&ledger), 7);
    prompt(&ledger, "prompt").unwrap();
    assert!(updated_at(&ledger) > 7);
}

#[test]
fn an_archived_conversation_stays_listed_refuses_prompts_and_can_return() {
    let ledger = ledger();
    change(
        &ledger,
        "snooze",
        &Change::Snooze {
            until_unix_ms: LATER,
        },
    );
    let archived = change(&ledger, "archive", &Change::Archive);
    assert_eq!(archived.archived_at_unix_ms, Some(NOW));
    assert_eq!(archived.snoozed_until_unix_ms, None);
    assert_eq!(ledger.list_conversations().unwrap().len(), 1);
    assert!(matches!(
        prompt(&ledger, "refused"),
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationArchived
        ))
    ));
    change(&ledger, "unarchive", &Change::Unarchive);
    prompt(&ledger, "accepted").unwrap();
}

#[test]
fn settle_and_snooze_replace_each_other_and_a_past_snooze_is_refused() {
    let ledger = ledger();
    change(&ledger, "settle", &Change::Settle);
    let snoozed = change(
        &ledger,
        "snooze",
        &Change::Snooze {
            until_unix_ms: LATER,
        },
    );
    assert_eq!(snoozed.settled_at_unix_ms, None);
    assert_eq!(snoozed.snoozed_until_unix_ms, Some(LATER));
    let settled = change(&ledger, "settle-again", &Change::Settle);
    assert_eq!(settled.snoozed_until_unix_ms, None);
    assert!(matches!(
        try_change(&ledger, "past", &Change::Snooze { until_unix_ms: NOW }),
        Err(LedgerError::Rejected(AgentChatRejection::SnoozeTimePassed))
    ));
}

#[test]
fn an_expired_snooze_wakes_on_the_clock_check() {
    let ledger = ledger();
    change(
        &ledger,
        "snooze",
        &Change::Snooze {
            until_unix_ms: LATER,
        },
    );
    assert_eq!(ledger.next_conversation_deadline().unwrap(), Some(LATER));
    ledger.wake_expired_snoozes(LATER - 1).unwrap();
    assert!(state(&ledger).snoozed_until_unix_ms.is_some());
    let before = summaries(&ledger).len();
    ledger.wake_expired_snoozes(LATER + 5_000).unwrap();
    assert_eq!(state(&ledger).snoozed_until_unix_ms, None);
    assert_eq!(summaries(&ledger).len(), before + 1);
    assert_eq!(ledger.next_conversation_deadline().unwrap(), None);
}

#[test]
fn a_new_message_a_failure_and_a_permission_request_each_wake_a_snooze() {
    let snooze = Change::Snooze {
        until_unix_ms: LATER,
    };
    let ledger = ledger();
    change(&ledger, "before-message", &snooze);
    let failing = started(&ledger, "message");
    assert_eq!(state(&ledger).snoozed_until_unix_ms, None);

    change(&ledger, "before-failure", &snooze);
    settle(&ledger, &failing, DurableTurnPhase::Failed);
    assert_eq!(state(&ledger).snoozed_until_unix_ms, None);

    change(&ledger, "before-permission", &snooze);
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO pending_provider_permissions(decision_id,conversation_id,run_id,binding_json,request_json) VALUES ('decision','conversation','run','{}','{}')",
            [],
        )
        .unwrap();
    assert_eq!(state(&ledger).snoozed_until_unix_ms, None);
}

#[test]
fn a_completed_turn_is_unread_until_a_visible_client_has_seen_it() {
    let ledger = ledger();
    let saved = started(&ledger, "prompt");
    let streaming = summaries(&ledger);
    assert!(!visit(&ledger, 1, false).unread);
    assert_eq!(summaries(&ledger), streaming);
    change(
        &ledger,
        "snooze",
        &Change::Snooze {
            until_unix_ms: LATER,
        },
    );
    settle(&ledger, &saved, DurableTurnPhase::Completed);
    assert!(state(&ledger).unread);
    assert!(state(&ledger).snoozed_until_unix_ms.is_some());
    assert!(visit(&ledger, 1, false).unread);
    assert!(!visit(&ledger, u64::MAX >> 1, false).unread);
    let read = summaries(&ledger);
    visit(&ledger, u64::MAX >> 1, true);
    assert_eq!(summaries(&ledger), read);

    let next = started(&ledger, "next");
    settle(&ledger, &next, DurableTurnPhase::Completed);
    assert!(state(&ledger).unread);
}

#[test]
fn a_client_that_rendered_everything_reads_a_completion_recorded_past_the_last_event() {
    let ledger = ledger();
    let saved = started(&ledger, "prompt");
    settle(&ledger, &saved, DurableTurnPhase::Completed);
    let tail = ledger
        .agent_chat_projection_page(&conversation(), 0, 100)
        .unwrap()
        .events
        .last()
        .unwrap()
        .cursor;
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_chat_conversation_states SET completed_cursor = ?1",
            [tail + 10],
        )
        .unwrap();
    assert!(visit(&ledger, 1, true).unread);
    let rendered = summaries(&ledger).last().copied().unwrap().max(tail);
    assert!(!visit(&ledger, rendered, false).unread);
}

#[test]
fn a_marked_conversation_stays_unread_until_it_is_opened() {
    let ledger = ledger();
    assert!(change(&ledger, "mark", &Change::MarkUnread).unread);
    assert!(visit(&ledger, 1_000, false).unread);
    assert!(!visit(&ledger, 1_000, true).unread);
}

#[test]
fn a_deleted_or_unknown_conversation_has_no_state_to_change() {
    let ledger = ledger();
    ledger
        .archive_agent_chat_conversation(&ReceiptId("delete".into()), HostEpoch(1), &conversation())
        .unwrap();
    assert!(matches!(
        try_change(&ledger, "pin", &Change::Pin),
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound
        ))
    ));
}

#[test]
fn a_ledger_written_before_conversation_states_gains_them_on_open() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    drop(SqliteLedger::open(&path).unwrap());
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER agent_chat_conversation_state_changed;
             DROP TRIGGER agent_chat_conversation_state_turn_ended;
             DROP TRIGGER agent_chat_conversation_state_permission_requested;
             DROP TRIGGER agent_chat_conversation_state_prompt_admitted;
             DROP TABLE agent_chat_conversation_states;
             DROP TABLE provider_account_rate_limits;",
        )
        .unwrap();
    drop(connection);
    let reopened = SqliteLedger::open(&path).unwrap();
    assert_eq!(reopened.next_conversation_deadline().unwrap(), None);
    drop(reopened);
    SqliteLedger::open(&path).unwrap();
}
