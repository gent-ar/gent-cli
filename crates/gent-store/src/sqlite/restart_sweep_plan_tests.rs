use gent_types::HostEpoch;
use rusqlite::{StatementStatus, TransactionBehavior, params};

use crate::SqliteLedger;

fn plan(ledger: &SqliteLedger, query: &str, values: impl rusqlite::Params) -> Vec<String> {
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap();
    statement
        .query_map(values, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn seed_completed_tools(ledger: &SqliteLedger, count: u64, epoch: u64) {
    let connection = ledger.lock().unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys = OFF; INSERT OR IGNORE INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode) VALUES ('conversation', 'run', 'codex', 'model', 'medium', 'agent');")
        .unwrap();
    for index in 0..count {
        for phase in ["started", "completed"] {
            let activity = serde_json::json!({"type": "toolActivity", "conversationId": "conversation", "runId": "run", "turnId": "turn", "hostEpoch": epoch, "cursor": index + 1, "activity": {"toolUseId": format!("tool-{epoch}-{index}"), "toolName": "Bash", "phase": phase, "input": null, "outputDigest": null, "parentToolUseId": null}});
            connection
                .execute(
                    "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation', ?1, 'activity', ?2)",
                    params![
                        format!("activity:{epoch}-{index}-{phase}"),
                        serde_json::json!({"conversationId": "conversation", "runId": "run", "activity": activity}).to_string()
                    ],
                )
                .unwrap();
        }
    }
}

fn sweep_steps(ledger: &SqliteLedger, epoch: u64) -> i32 {
    let mut connection = ledger.lock().unwrap();
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let swept = super::since(&transaction).unwrap();
    transaction
        .prepare_cached(super::SWEPT_ACTIVITY)
        .unwrap()
        .reset_status(StatementStatus::VmStep);
    let (tools, children) =
        super::open_activity(&transaction, swept.projection_cursor, HostEpoch(epoch)).unwrap();
    assert!(tools.is_empty() && children.is_empty());
    let steps = transaction
        .prepare_cached(super::SWEPT_ACTIVITY)
        .unwrap()
        .get_status(StatementStatus::VmStep);
    super::mark(&transaction, HostEpoch(epoch)).unwrap();
    transaction.commit().unwrap();
    steps
}

#[test]
fn restart_reads_only_the_facts_recorded_since_the_last_restart() {
    let ledger = SqliteLedger::in_memory().unwrap();
    seed_completed_tools(&ledger, 500, 1);
    let first = sweep_steps(&ledger, 2);
    seed_completed_tools(&ledger, 5, 2);
    let later = sweep_steps(&ledger, 3);
    let again = sweep_steps(&ledger, 3);
    assert!(first > 500 * 10, "{first}");
    assert!(later * 20 < first, "{later} against {first}");
    assert!(again <= later, "{again} against {later}");
}

#[test]
fn restart_reads_go_through_indexes() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let activity = plan(&ledger, super::SWEPT_ACTIVITY, params!["conversation", 0]);
    assert!(
        activity.iter().any(|step| step.starts_with(
            "SEARCH agent_chat_projection_events USING INDEX agent_chat_projection_events_by_activity_type"
        )),
        "{activity:?}"
    );
    let last = plan(&ledger, super::LAST_SWEEP, []);
    assert!(
        last.iter().all(|step| !step.starts_with("SCAN events")),
        "{last:?}"
    );
}
