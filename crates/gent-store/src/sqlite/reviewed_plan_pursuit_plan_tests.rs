use crate::SqliteLedger;

fn plan(query: &str) -> Vec<String> {
    let ledger = SqliteLedger::in_memory().unwrap();
    let connection = ledger.lock().unwrap();
    connection
        .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
        .unwrap()
        .query_map(["1", super::WHITESPACE], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn plans_awaiting_review_are_found_from_plan_mode_runs_only() {
    let steps = plan(super::AWAITING_REVIEW);
    let scans = steps
        .iter()
        .filter(|step| step.starts_with("SCAN"))
        .collect::<Vec<_>>();
    assert_eq!(scans, ["SCAN s", "SCAN a"], "{steps:?}");
    assert!(
        steps.iter().any(|step| step.starts_with("LIST SUBQUERY")),
        "{steps:?}"
    );
}

#[test]
fn a_blank_plan_is_blank_by_the_same_rule_everywhere() {
    let whitespace = ('\0'..=char::MAX)
        .filter(|character| character.is_whitespace())
        .collect::<String>();
    assert_eq!(super::WHITESPACE, whitespace);
}
