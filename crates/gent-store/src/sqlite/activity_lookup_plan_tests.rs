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
                .map(|step| step.replace("COVERING ", ""))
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
            "conversation_activity_facts_by_tool",
        ),
        (
            super::super::turn_terminal::UNFINISHED_TERMINAL,
            3,
            "conversation_activity_facts_by_turn_type",
        ),
        (
            super::super::projection_liveness::LATEST_ROOT_PHASE,
            3,
            "conversation_activity_facts_by_turn_type",
        ),
        (
            super::super::tool_settlement::OPEN_TOOLS,
            1,
            "conversation_activity_facts_by_turn_type",
        ),
        (
            super::ENDED_CHILD,
            3,
            "agent_chat_projection_events_by_activity_type",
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
fn an_open_wait_checks_its_chats_and_messages_without_reading_the_rest_of_the_ledger() {
    use super::super::{conversation_delegation_ledger::message_joins, liveness::working};
    for (query, parameters, indexes) in [
        (
            message_joins(),
            2,
            [
                "agent_chat_prompt_dispatches_pending",
                "agent_chat_projection_events_by_activity_type",
            ],
        ),
        (
            format!("SELECT {}", working("?1")),
            1,
            [
                "turns_open_by_conversation",
                "agent_chat_conversation_links_parent",
            ],
        ),
    ] {
        let plan = plan(&query, parameters);
        for index in indexes {
            assert!(uses(&plan, index), "{query}: {plan:?}");
        }
        assert!(
            !plan
                .iter()
                .any(|step| step.starts_with("SCAN") && step != "SCAN CONSTANT ROW"),
            "{query}: {plan:?}"
        );
    }
}

#[test]
fn a_goal_looks_up_only_the_chats_and_commands_it_can_wait_for() {
    use super::super::goal_ledger::turns::{
        last_turn_only_waited, other_chats_working, unanswered_end,
    };
    for (query, indexes) in [
        (
            other_chats_working(),
            [
                "agent_chat_conversation_links_parent",
                "turns_open_by_conversation",
                "conversation_activity_facts_by_type",
            ],
        ),
        (
            last_turn_only_waited(),
            [
                "runs_by_conversation",
                "turns_by_run_sequence",
                "conversation_activity_facts_by_turn_type",
            ],
        ),
        (
            unanswered_end(),
            [
                "conversation_activity_facts_by_background",
                "conversation_activity_facts_by_tool",
                "conversation_activity_facts_by_type",
            ],
        ),
    ] {
        let plan = plan(&query, 1);
        for index in indexes {
            assert!(uses(&plan, index), "{index} {query}: {plan:#?}");
        }
        assert!(
            !plan.iter().any(|step| step.starts_with("SCAN")
                && step != "SCAN CONSTANT ROW"
                && !step.starts_with("SCAN (subquery-")),
            "{query}: {plan:#?}"
        );
    }
}

#[test]
fn settling_a_turn_looks_up_each_tool_and_each_subagent_directly() {
    use super::super::tool_settlement::{OPEN_CHILDREN, OPEN_TOOLS};
    for (query, inner) in [
        (
            OPEN_TOOLS,
            vec!["g USING INDEX conversation_activity_facts_by_tool"],
        ),
        (
            OPEN_CHILDREN,
            vec![
                "s USING INDEX conversation_activity_facts_by_child",
                "g USING INDEX conversation_activity_facts_by_child_work",
            ],
        ),
    ] {
        let plan = plan(query, 1);
        assert!(
            uses(&plan, "conversation_activity_facts_by_turn_type"),
            "{query}: {plan:?}"
        );
        for search in inner {
            assert!(
                plan.iter()
                    .any(|step| step.starts_with(&format!("SEARCH {search} "))),
                "{query}: {plan:?}"
            );
        }
    }
}

#[test]
fn looking_up_a_prompt_fact_reads_only_that_message() {
    for kinds in [
        ["promptHeld"].as_slice(),
        ["promptReleased", "promptCanceled"].as_slice(),
    ] {
        let query = super::super::agent_chat_ledger::prompt_admission_hold::recorded_query(kinds);
        let plan = plan(&query, 3);
        assert!(
            uses(&plan, "conversation_activity_facts_by_message"),
            "{query}: {plan:?}"
        );
    }
}

#[test]
fn opening_an_existing_ledger_replaces_its_activity_indexes_once() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gent.db");
    let indexes = || {
        let ledger = SqliteLedger::open(&path).unwrap();
        let connection = ledger.lock().unwrap();
        connection
            .prepare("SELECT name, rootpage FROM sqlite_master WHERE type = 'index' AND tbl_name = 'conversation_activity_facts' AND sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let current = indexes();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE INDEX conversation_activity_facts_by_run_cursor ON conversation_activity_facts (conversation_id, run_id, cursor);
             CREATE INDEX conversation_activity_facts_by_turn ON conversation_activity_facts (conversation_id, run_id, json_extract(payload, '$.turnId'), cursor);",
        )
        .unwrap();
    assert_eq!(indexes(), current);
}
