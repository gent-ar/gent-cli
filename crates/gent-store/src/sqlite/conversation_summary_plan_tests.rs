use crate::SqliteLedger;

#[test]
fn the_files_of_a_summary_are_sought_by_the_turns_it_covers() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {}", super::FILES))
        .unwrap()
        .query_map(["conversation", "[]"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for step in [
        "SEARCH f USING INDEX conversation_activity_facts_by_turn_type (conversation_id=? AND run_id=? AND <expr>=? AND <expr>=?)",
        "INDEX agent_chat_edited_files_by_turn (conversation_id=? AND turn_id=?)",
    ] {
        assert!(
            plan.iter().any(|seen| seen.contains(step)),
            "{step}: {plan:?}"
        );
    }
    assert!(
        !plan.iter().any(|step| ["SCAN f", "SCAN e", "SCAN t"]
            .iter()
            .any(|scan| step.starts_with(scan))),
        "{plan:?}"
    );
}
