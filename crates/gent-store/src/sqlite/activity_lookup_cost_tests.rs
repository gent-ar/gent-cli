use rusqlite::{Params, StatementStatus, params};
use serde_json::{Value, json};

use super::super::{
    goal_ledger::turns::{last_turn_only_waited, other_chats_working, unanswered_end},
    normalized_session_ledger_tests::prepare,
    projection_liveness::LATEST_ROOT_PHASE,
    tool_settlement::{OPEN_CHILDREN, OPEN_TOOLS},
    turn_terminal::UNFINISHED_TERMINAL,
};
use super::REPEATED_TOOL_PHASE;
use crate::SqliteLedger;

fn recorded(facts: impl FnOnce(&str) -> Vec<Value>) -> (SqliteLedger, String) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    let connection = ledger.lock().unwrap();
    for (index, fact) in facts(&turn_id).into_iter().enumerate() {
        connection
            .execute(
                "INSERT INTO conversation_activity_facts (conversation_id, run_id, host_epoch, cursor, payload) VALUES ('conversation-a', 'run-a', 1, ?1, ?2)",
                params![1_000_000 + index, fact.to_string()],
            )
            .unwrap();
    }
    drop(connection);
    (ledger, turn_id)
}

fn tool(turn_id: &str, tool_use_id: &str, phase: &str) -> Value {
    json!({"type": "toolActivity", "turnId": turn_id, "activity": {"toolUseId": tool_use_id, "phase": phase}})
}

fn outputs(turn_id: &str, count: usize) -> impl Iterator<Item = Value> {
    let output =
        json!({"type": "toolOutput", "turnId": turn_id, "toolUseId": "tool", "text": "line"});
    std::iter::repeat_n(output, count)
}

fn steps(ledger: &SqliteLedger, query: &str, values: impl Params) -> i32 {
    let connection = ledger.lock().unwrap();
    let mut statement = connection.prepare(query).unwrap();
    let mut rows = statement.query(values).unwrap();
    while rows.next().unwrap().is_some() {}
    drop(rows);
    statement.get_status(StatementStatus::VmStep)
}

#[test]
fn recording_a_tool_event_costs_the_same_however_many_facts_its_turn_holds() {
    let costs = |facts| {
        let (ledger, turn_id) = recorded(|turn_id| {
            [
                json!({"type": "rootPhase", "turnId": turn_id, "phase": "thinking"}),
                tool(turn_id, "tool", "started"),
            ]
            .into_iter()
            .chain(outputs(turn_id, facts))
            .collect()
        });
        let turn = params!["conversation-a", "run-a", turn_id];
        [
            steps(&ledger, UNFINISHED_TERMINAL, turn),
            steps(&ledger, LATEST_ROOT_PHASE, turn),
            steps(
                &ledger,
                REPEATED_TOOL_PHASE,
                params!["conversation-a", "run-a", turn_id, "tool"],
            ),
        ]
    };
    assert_eq!(costs(3000), costs(30));
}

#[test]
fn settling_a_turn_costs_in_proportion_to_its_tools() {
    let cost = |tools| {
        let (ledger, turn_id) = recorded(|turn_id| {
            ["started", "completed"]
                .into_iter()
                .flat_map(|phase| {
                    (0..tools).map(move |index| tool(turn_id, &format!("tool-{index}"), phase))
                })
                .collect()
        });
        steps(&ledger, OPEN_TOOLS, [turn_id])
    };
    assert!(cost(200) <= 2 * cost(100));
}

#[test]
fn settling_subagents_does_not_read_the_output_of_earlier_turns() {
    let cost = |earlier| {
        let (ledger, turn_id) = recorded(|turn_id| {
            outputs("earlier-turn", earlier)
                .chain([json!({"type": "subagentStarted", "turnId": turn_id, "childId": "child"})])
                .collect()
        });
        steps(&ledger, OPEN_CHILDREN, [turn_id])
    };
    assert_eq!(cost(3000), cost(30));
}

#[test]
fn a_goal_checks_what_it_waits_for_at_the_same_cost_however_long_the_chats_are() {
    let cost = |ended| {
        let (ledger, _) = recorded(|turn_id| {
            (0..ended)
                .flat_map(|index| {
                    ["started", "completed"].map(|phase| tool("earlier", &format!("tool-{index}"), phase))
                })
                .chain([
                    tool(turn_id, "server", "background"),
                    json!({"type": "conversationMessageSent", "turnId": turn_id, "targetConversationId": "conversation-a"}),
                ])
                .collect()
        });
        let connection = ledger.lock().unwrap();
        connection
            .execute(
                "INSERT INTO agent_chat_conversation_links (child_conversation_id, parent_conversation_id, label, created_run_id, created_turn_id, created_at_unix_seconds) VALUES ('conversation-a', 'parent-a', 'Child', 'parent-run', 'parent-turn', 1)",
                [],
            )
            .unwrap();
        for sequence in 0..ended {
            connection
                .execute(
                    "INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES (?1, 'conversation-a', 'run-a', ?2, 'completed', 1)",
                    params![format!("ended-{sequence}"), 1_000 + sequence],
                )
                .unwrap();
        }
        drop(connection);
        [
            steps(&ledger, &other_chats_working(), ["parent-a"]),
            steps(&ledger, &other_chats_working(), ["conversation-a"]),
            steps(&ledger, &last_turn_only_waited(), ["conversation-a"]),
            steps(&ledger, &unanswered_end(), ["conversation-a"]),
        ]
    };
    assert_eq!(cost(3000), cost(30));
}
