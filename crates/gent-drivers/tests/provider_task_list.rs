use gent_drivers::{
    PublicProvider,
    public_protocol::{PublicWireFact, normalize_public_frame},
};
use gent_types::{NormalizedLifecycleSignal, ToolActivity, ToolPhase};
use serde_json::{Value, json};

fn tools(provider: PublicProvider, frame: &Value) -> Vec<ToolActivity> {
    normalize_public_frame(provider, frame)
        .into_iter()
        .map(|fact| match fact {
            PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity { activity }) => {
                activity
            }
            other => panic!("a task list change is only a tool activity: {other:?}"),
        })
        .collect()
}

fn claude_input(name: &str, input: &Value) -> Value {
    let frame = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":name,"input":input,"caller":{"type":"direct"}}]},"parent_tool_use_id":null,"session_id":"s"});
    let [activity] = tools(PublicProvider::Claude, &frame).try_into().unwrap();
    assert_eq!(activity.tool_name, name);
    activity.input.unwrap()
}

#[test]
fn claude_task_calls_keep_the_fields_that_build_the_list() {
    for (name, input) in [
        (
            "TaskCreate",
            json!({"subject":"Fix the parser","description":"Handle empty input","activeForm":"Fixing the parser"}),
        ),
        (
            "TaskUpdate",
            json!({"taskId":"1","status":"completed","description":"Handled empty input"}),
        ),
        ("TaskUpdate", json!({"taskId":"1","status":"in_progress"})),
        (
            "TaskUpdate",
            json!({"taskId":"1","subject":"Fix the lexer"}),
        ),
    ] {
        assert_eq!(claude_input(name, &input), input, "{name}");
    }
}

fn codex_plan(turn_id: &str, first: &str, second: &str) -> Value {
    json!({"method":"turn/plan/updated","params":{"threadId":"thread","turnId":turn_id,"explanation":"Inspect first","plan":[
        {"step":"Inspect the workspace","status":first},
        {"step":"Implement the change","status":second}
    ]}})
}

#[test]
fn a_codex_plan_update_is_the_turns_task_list() {
    let [activity] = tools(
        PublicProvider::Codex,
        &codex_plan("turn-1", "completed", "inProgress"),
    )
    .try_into()
    .unwrap();
    assert_eq!(
        activity,
        ToolActivity {
            tool_use_id: "turn-1:plan".into(),
            tool_name: "update_plan".into(),
            phase: ToolPhase::Completed,
            input: Some(json!({"explanation":"Inspect first","plan":[
                {"content":"Inspect the workspace","status":"completed"},
                {"content":"Implement the change","status":"inProgress"}
            ]})),
            output_digest: None,
            parent_tool_use_id: None,
        }
    );
}

#[test]
fn codex_plan_updates_of_one_turn_replace_each_other() {
    let id = |turn: &str, status: &str| {
        tools(PublicProvider::Codex, &codex_plan(turn, status, "pending"))[0]
            .tool_use_id
            .clone()
    };
    assert_eq!(id("turn-1", "inProgress"), id("turn-1", "completed"));
    assert_ne!(id("turn-1", "completed"), id("turn-2", "completed"));
}
