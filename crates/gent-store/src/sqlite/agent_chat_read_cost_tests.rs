use gent_ports::{AgentChatReadLedger, AgentChatWorkspaceLedger};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatProvider, AgentChatRunId, AgentChatSelection, HostEpoch, ReceiptId, WorkspaceRecord,
};
use rusqlite::StatementStatus;

use super::open_turns_query;
use crate::SqliteLedger;

fn idle_after(turns: u64) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("conversation".into()),
                run_id: AgentChatRunId("run".into()),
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
    ledger
        .lock()
        .unwrap()
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) SELECT 'turn-' || i, 'conversation', 'run', i, 'completed', 1 FROM n",
            [turns],
        )
        .unwrap();
    ledger
}

fn open_turn_steps(ledger: &SqliteLedger) -> i32 {
    let summary = ledger.read_agent_chat_summary("conversation").unwrap();
    assert_eq!((summary.queue_delivery, summary.live_turn), (None, None));
    let steps = ledger
        .lock()
        .unwrap()
        .prepare_cached(&open_turns_query())
        .unwrap()
        .get_status(StatementStatus::VmStep);
    assert!(steps > 0);
    steps
}

#[test]
fn a_summary_finds_open_turns_without_walking_the_finished_ones() {
    assert_eq!(
        open_turn_steps(&idle_after(2_000)),
        open_turn_steps(&idle_after(10))
    );
}

#[test]
fn open_turns_are_searched_by_conversation() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {}", open_turns_query()))
        .unwrap()
        .query_map(["conversation"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        plan[0],
        "SEARCH t USING INDEX turns_open_by_conversation (conversation_id=?)"
    );
    assert!(
        plan.iter()
            .all(|step| !step.starts_with("SCAN") && !step.contains("TEMP B-TREE")),
        "{plan:#?}"
    );
}
