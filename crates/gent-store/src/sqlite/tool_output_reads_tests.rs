use crate::SqliteLedger;

fn plan(query: &str, parameters: usize) -> Vec<String> {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap();
    statement
        .query_map(
            rusqlite::params_from_iter(vec!["value"; parameters]),
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn output_reads_seek_one_command_instead_of_scanning_the_conversation() {
    for (query, parameters, index) in [
        (
            super::OUTPUT_FACTS,
            2,
            "conversation_activity_facts_by_output",
        ),
        (
            super::STREAMED_TOTALS,
            3,
            "agent_chat_projection_events_by_activity_type",
        ),
    ] {
        let plan = plan(query, parameters);
        assert!(
            plan.iter()
                .any(|step| step.starts_with("SEARCH") && step.contains(index)),
            "{query}: {plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.starts_with("SCAN")),
            "{plan:?}"
        );
    }
}
