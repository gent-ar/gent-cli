use crate::SqliteLedger;

#[test]
fn a_run_reads_only_the_background_launches_of_its_conversation_since_the_last_restart() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {}{}", super::OPEN, super::RUN))
        .unwrap();
    let plan = statement
        .query_map(rusqlite::params!["run", 0], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter().any(|step| step.starts_with(
            "SEARCH f USING INDEX conversation_activity_facts_by_background (conversation_id=? AND cursor>?)"
        )),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|step| step.starts_with("SCAN")),
        "{plan:?}"
    );
}
