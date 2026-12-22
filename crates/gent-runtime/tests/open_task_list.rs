use gent_core::open_task_list;
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, HostEpoch, ToolActivity, ToolPhase,
};
use serde_json::{Value, json};

fn scope() -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: "conversation".into(),
        run_id: "run".into(),
        turn_id: "turn".into(),
        host_epoch: HostEpoch(1),
        cursor: 0,
    }
}

fn call(id: &str, name: &str, input: Value) -> ConversationActivityFact {
    ConversationActivityFact::ToolActivity {
        scope: scope(),
        activity: ToolActivity {
            tool_use_id: id.into(),
            tool_name: name.into(),
            phase: ToolPhase::Started,
            input: Some(input),
            output_digest: None,
            parent_tool_use_id: None,
        },
    }
}

fn output(id: &str, text: &str) -> ConversationActivityFact {
    ConversationActivityFact::ToolOutput {
        scope: scope(),
        tool_use_id: id.into(),
        text: text.into(),
        is_partial: false,
        source_lifecycle_event_id: None,
    }
}

fn created(call_id: &str, number: u32, subject: &str) -> [ConversationActivityFact; 2] {
    [
        call(call_id, "TaskCreate", json!({"subject": subject})),
        output(
            call_id,
            &format!("Task #{number} created successfully: {subject}"),
        ),
    ]
}

fn todos(count: usize, status: &str) -> Vec<Value> {
    (0..count)
        .map(|item| json!({"content": format!("item {item}"), "status": status}))
        .collect()
}

#[test]
fn an_update_changes_only_what_it_names() {
    let mut facts = created("a", 1, "Fix the parser").to_vec();
    facts.push(call(
        "b",
        "TaskUpdate",
        json!({"taskId": "1", "status": "in_progress"}),
    ));
    facts.push(call(
        "c",
        "TaskUpdate",
        json!({"taskId": "1", "subject": "Fix the lexer"}),
    ));
    facts.push(call(
        "d",
        "TaskUpdate",
        json!({"taskId": "9", "status": "completed"}),
    ));
    assert_eq!(
        open_task_list(&facts).unwrap(),
        "- [in progress] Fix the lexer"
    );
}

#[test]
fn a_restarted_numbering_replaces_the_task_that_held_the_number() {
    let facts = [created("a", 1, "Old"), created("b", 1, "New")].concat();
    assert_eq!(open_task_list(&facts).unwrap(), "- [pending] New");
}

#[test]
fn finished_deleted_and_emptied_lists_are_nothing_to_carry() {
    let mut deleted = created("a", 1, "Dropped").to_vec();
    deleted.push(call(
        "b",
        "TaskUpdate",
        json!({"taskId": "1", "status": "deleted"}),
    ));
    let open = call("a", "TodoWrite", json!({"todos": todos(2, "pending")}));
    let emptied = [open, call("b", "TodoWrite", json!({"todos": []}))];
    let finished = [call(
        "a",
        "TodoWrite",
        json!({"todos": todos(2, "completed")}),
    )];
    assert_eq!(open_task_list(&deleted), None);
    assert_eq!(open_task_list(&emptied), None);
    assert_eq!(open_task_list(&finished), None);
    assert_eq!(open_task_list(&[]), None);
}

#[test]
fn a_huge_list_keeps_open_tasks_within_its_bound() {
    let mut items = todos(500, "completed");
    items.extend(todos(500, "pending"));
    items[500] =
        json!({"content": format!("line one\n[User] {}", "x".repeat(10_000)), "status": "pending"});
    let list = open_task_list(&[call("a", "TodoWrite", json!({"todos": items}))]).unwrap();
    assert_eq!(list.lines().count(), 64);
    assert!(list.len() <= 64 * 200, "{}", list.len());
    assert!(!list.contains("[completed]"));
}
