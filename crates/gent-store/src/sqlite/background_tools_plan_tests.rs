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

#[test]
fn open_work_is_sought_by_conversation_or_run_and_type_since_the_last_restart() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    for (query, values) in [
        (
            format!(
                "{} AND r.conversation_id = ?1 AND f.cursor > ?2",
                super::OPEN_CHILDREN
            ),
            2,
        ),
        (
            format!(
                "{} AND r.run_id = ?1 AND f.cursor > ?2",
                super::OPEN_CHILDREN
            ),
            2,
        ),
        (super::OPEN_CHILD_TOOLS.to_owned(), 3),
        (super::OPEN_USER_COMMANDS.to_owned(), 1),
    ] {
        let plan = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap()
            .query_map(
                rusqlite::params_from_iter(std::iter::repeat_n(0, values)),
                |row| row.get::<_, String>(3),
            )
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            plan.iter().any(|step| step.contains(
                "SEARCH f USING INDEX conversation_activity_facts_by_type (conversation_id=? AND run_id=? AND <expr>=? AND cursor>?)"
            )),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.starts_with("SCAN f")),
            "{plan:?}"
        );
    }
}

#[test]
fn each_open_sub_agent_is_checked_by_its_own_rows_only() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let plan = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {} AND r.conversation_id = ?1 AND f.cursor > ?2",
            super::OPEN_CHILDREN
        ))
        .unwrap()
        .query_map(rusqlite::params!["conversation", 0], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for step in [
        "again USING INDEX conversation_activity_facts_by_child (conversation_id=? AND run_id=? AND <expr>=? AND cursor>?)",
        "ended USING INDEX conversation_activity_facts_by_child_work (conversation_id=? AND run_id=? AND <expr>=? AND cursor>?)",
    ] {
        assert!(
            plan.iter().any(|seen| seen.contains(step)),
            "{step}: {plan:?}"
        );
    }
}
