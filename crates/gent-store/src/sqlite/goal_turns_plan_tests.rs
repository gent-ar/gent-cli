use crate::SqliteLedger;

#[test]
fn observing_goal_turns_reads_only_the_facts_of_each_prompt() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let query = format!("EXPLAIN QUERY PLAN {}", super::observation_query());
    let plan = connection
        .prepare(&query)
        .unwrap()
        .query_map(rusqlite::params!["conversation-1", 0, 64], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let fact_reads = plan
        .iter()
        .filter(|step| step.contains("conversation_activity_facts"))
        .collect::<Vec<_>>();
    assert_eq!(fact_reads.len(), 3, "{plan:?}");
    let one_message =
        "USING INDEX conversation_activity_facts_by_message (conversation_id=? AND <expr>=?)";
    assert!(
        fact_reads.iter().all(|step| step.contains(one_message)),
        "{plan:?}"
    );
}
