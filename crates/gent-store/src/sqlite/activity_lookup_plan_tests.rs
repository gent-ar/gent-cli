use crate::SqliteLedger;

fn plan(query: &str, parameters: usize) -> Vec<String> {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap();
    let values = vec!["value"; parameters];
    statement
        .query_map(rusqlite::params_from_iter(values), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn uses(plan: &[String], index: &str) -> bool {
    plan.iter()
        .any(|step| step.starts_with("SEARCH") && step.contains(&format!("USING INDEX {index}")))
}

#[test]
fn recording_a_tool_phase_reads_only_that_tool_or_turn_instead_of_the_whole_conversation() {
    for (query, parameters, index) in [
        (
            super::DETACHED_OWNER,
            2,
            "conversation_activity_facts_by_tool",
        ),
        (
            super::REPEATED_TOOL_PHASE,
            4,
            "conversation_activity_facts_by_",
        ),
        (
            super::super::turn_terminal::UNFINISHED_TERMINAL,
            3,
            "conversation_activity_facts_by_turn",
        ),
        (
            super::super::tool_settlement::OPEN_TOOLS,
            1,
            "conversation_activity_facts_by_turn",
        ),
    ] {
        let plan = plan(query, parameters);
        assert!(uses(&plan, index), "{query}: {plan:?}");
        assert!(
            !plan.iter().any(|step| step.starts_with("SCAN")),
            "{query}: {plan:?}"
        );
    }
}

#[test]
fn looking_up_a_prompt_fact_reads_only_that_message() {
    let query = "SELECT 1 FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.type') IN ('promptReleased', 'promptCanceled') AND json_extract(payload, '$.messageId') = ?3 LIMIT 1";
    let plan = plan(query, 3);
    assert!(
        uses(&plan, "conversation_activity_facts_by_message"),
        "{plan:?}"
    );
}

#[test]
fn restart_settlement_reads_only_tool_and_child_facts_instead_of_every_fact() {
    let tools = plan(super::super::tool_settlement::OPEN_TOOLS_BEFORE_EPOCH, 1);
    assert!(
        uses(&tools, "conversation_activity_facts_by_tool_phase"),
        "{tools:?}"
    );
    assert!(
        uses(&tools, "conversation_activity_facts_by_tool_turn"),
        "{tools:?}"
    );
    assert!(
        !tools.iter().any(|step| step.starts_with("SCAN")),
        "{tools:?}"
    );
    let children = plan(super::super::tool_settlement::OPEN_CHILDREN_BEFORE_EPOCH, 1);
    assert!(
        uses(&children, "conversation_activity_facts_by_work"),
        "{children:?}"
    );
    assert!(
        children
            .iter()
            .filter(|step| step.starts_with("SCAN"))
            .all(|step| step.ends_with("USING INDEX conversation_activity_facts_by_work")),
        "{children:?}"
    );
}
