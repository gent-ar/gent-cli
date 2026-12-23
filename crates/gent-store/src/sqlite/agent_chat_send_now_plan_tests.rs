use crate::SqliteLedger;

#[test]
fn the_running_turn_is_read_from_the_open_turns_of_its_conversation() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            super::running_turn_query()
        ))
        .unwrap();
    let plan = statement
        .query_map(["c"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("turns_open_by_conversation")),
        "{plan:?}"
    );
    assert!(
        !plan
            .iter()
            .any(|step| step.starts_with("SCAN t") || step.contains("conversation_activity_facts")),
        "{plan:?}"
    );
}
