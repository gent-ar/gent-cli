use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger, Ledger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, HostEpoch, ReceiptId, WorkspaceRecord,
};
use tokio::sync::watch;

use super::{APPENDED, LedgerWake};
use crate::{SqliteLedger, sqlite::agent_chat_projection_ledger::append_summary};

const SELECT_A_NEW_RUN: &str = "INSERT INTO runs (run_id, provider, conversation_id) VALUES ('run-b-next', 'codex', 'b');
    INSERT INTO agent_chat_run_selections (run_id, provider, model, effort, mode) SELECT 'run-b-next', provider, model, effort, mode FROM agent_chat_run_selections WHERE run_id = 'run-b';";

#[test]
fn a_committed_write_notifies_and_a_read_does_not() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let mut commits = ledger.commits();
    ledger.host_ingress().unwrap();
    assert!(!commits.has_changed().unwrap());
    ledger.close_ingress(HostEpoch(1)).unwrap();
    assert!(commits.has_changed().unwrap());
    commits.borrow_and_update();
    ledger.host_ingress().unwrap();
    assert!(!commits.has_changed().unwrap());
}

#[test]
fn the_notification_lands_after_the_write_is_readable() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let mut commits = ledger.commits();
    let reader = ledger.clone();
    let observed = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(commits.changed())
            .unwrap();
        reader.host_ingress().unwrap()
    });
    let written = ledger.close_ingress(HostEpoch(1)).unwrap();
    assert_eq!(observed.join().unwrap(), written);
}

#[test]
fn a_blocking_wait_wakes_on_a_commit_and_times_out_without_one() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let mut seen = ledger.commit_count();
    let soon = std::time::Instant::now() + std::time::Duration::from_millis(50);
    assert!(!ledger.wait_for_commit(&mut seen, soon));
    let writer = ledger.clone();
    let written = std::thread::spawn(move || writer.close_ingress(HostEpoch(1)).unwrap());
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    assert!(ledger.wait_for_commit(&mut seen, later));
    assert_eq!(seen, ledger.commit_count());
    assert_eq!(ledger.host_ingress().unwrap(), written.join().unwrap());
}

fn conversation(ledger: &SqliteLedger, name: &str) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{name}")),
                idempotency_key: format!("create-key-{name}"),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(name.into()),
                run_id: AgentChatRunId(format!("run-{name}")),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
}

fn two_conversations() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "a");
    conversation(&ledger, "b");
    ledger
}

fn append(ledger: &SqliteLedger, conversation: &str, source: &str) {
    append_summary(&ledger.lock().unwrap(), conversation, source).unwrap();
}

fn woken(wakes: &mut watch::Receiver<u64>) -> bool {
    let changed = wakes.has_changed().unwrap();
    wakes.borrow_and_update();
    changed
}

#[test]
fn a_write_wakes_only_the_followers_of_its_own_conversation() {
    let ledger = two_conversations();
    let mut a = ledger.wakes(LedgerWake::Conversation("a"));
    let mut also_a = ledger.wakes(LedgerWake::Conversation("a"));
    let mut b = ledger.wakes(LedgerWake::Conversation("b"));
    append(&ledger, "a", "first");
    assert!(woken(&mut a) && woken(&mut also_a));
    assert!(!woken(&mut b));
    append(&ledger, "b", "second");
    assert!(woken(&mut b));
    assert!(!woken(&mut a));
}

#[test]
fn a_write_without_a_projection_row_wakes_only_commit_followers() {
    let ledger = two_conversations();
    let mut a = ledger.wakes(LedgerWake::Conversation("a"));
    let mut summaries = ledger.wakes(LedgerWake::Summaries);
    let mut commits = ledger.wakes(LedgerWake::Commit);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    assert!(woken(&mut commits));
    assert!(!woken(&mut a) && !woken(&mut summaries));
}

#[test]
fn a_new_host_epoch_wakes_every_follower() {
    let ledger = two_conversations();
    let mut a = ledger.wakes(LedgerWake::Conversation("a"));
    let mut b = ledger.wakes(LedgerWake::Conversation("b"));
    let mut summaries = ledger.wakes(LedgerWake::Summaries);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    assert!(woken(&mut a) && woken(&mut b) && woken(&mut summaries));
}

#[test]
fn a_rolled_back_row_wakes_nobody_and_the_next_row_still_does() {
    let ledger = two_conversations();
    let mut a = ledger.wakes(LedgerWake::Conversation("a"));
    let mut connection = ledger.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    append_summary(&transaction, "a", "undone").unwrap();
    transaction.rollback().unwrap();
    drop(connection);
    assert!(!woken(&mut a));
    append(&ledger, "a", "kept");
    assert!(woken(&mut a));
}

#[test]
fn a_row_written_through_another_connection_is_announced_with_the_next_write() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "a");
    let mut a = ledger.wakes(LedgerWake::Conversation("a"));
    append(&SqliteLedger::open(&path).unwrap(), "a", "elsewhere");
    ledger.close_ingress(HostEpoch(1)).unwrap();
    assert!(woken(&mut a));
}

#[test]
fn a_conversation_nobody_follows_any_more_is_forgotten() {
    let ledger = two_conversations();
    let kept = ledger.wakes(LedgerWake::Conversation("a"));
    drop(ledger.wakes(LedgerWake::Conversation("b")));
    let again = ledger.wakes(LedgerWake::Conversation("a"));
    let followers = ledger.commits.followers();
    assert_eq!(followers.conversations.len(), 1);
    assert_eq!(followers.conversations["a"].receiver_count(), 2);
    drop(followers);
    drop((kept, again));
}

#[test]
fn new_rows_are_found_from_the_last_seen_cursor() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {APPENDED}"))
        .unwrap()
        .query_map([1], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(plan.len(), 1, "{plan:?}");
    assert!(
        plan[0].starts_with("SEARCH") && plan[0].contains("INTEGER PRIMARY KEY"),
        "{plan:?}"
    );
}

#[test]
fn a_queued_prompt_moved_to_a_new_run_wakes_its_own_conversation() {
    let ledger = two_conversations();
    let [a, _] = ["a", "b"].map(|name| {
        ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("prompt-{name}")),
                receipt_id: ReceiptId(format!("prompt-receipt-{name}")),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(name.into()),
                disposition: AgentChatPromptDisposition::Send,
                text: "hello".into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap()
    });
    ledger
        .release_agent_chat_prompt_after_readiness(&a.message.message_id, &a.run_id, HostEpoch(1))
        .unwrap();
    ledger
        .lock()
        .unwrap()
        .execute_batch(SELECT_A_NEW_RUN)
        .unwrap();
    let mut b = ledger.wakes(LedgerWake::Conversation("b"));
    let claimed = ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(claimed.message.message_id, a.message.message_id);
    assert!(woken(&mut b));
}
