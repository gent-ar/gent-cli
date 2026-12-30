use gent_types::{
    AgentChatProjectionEvent, ConversationActivityFact, ConversationActivityScope, HostEpoch,
    ToolActivity, ToolPhase,
};
use serde_json::{Value, json};

use crate::SqliteLedger;
use crate::sqlite::normalized_session_ledger_tests::{batch, prepare};

const CONVERSATION: &str = "conversation-a";
const WINDOW_TURNS: u16 = 20;

struct Chat {
    ledger: SqliteLedger,
    turn: String,
    facts: u64,
}

impl Chat {
    fn new() -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        let turn = prepare(&ledger);
        ledger
            .lock()
            .unwrap()
            .execute("UPDATE turns SET phase = 'completed'", [])
            .unwrap();
        Self {
            ledger,
            turn,
            facts: 0,
        }
    }

    fn turns(&mut self, count: u64) {
        for _ in 0..count {
            self.turn = format!("later-turn-{}", self.facts);
            self.ledger
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) VALUES (?1, ?2, 'run-a', ?3, 'completed', 1)",
                    rusqlite::params![self.turn, CONVERSATION, self.facts + 100],
                )
                .unwrap();
            let scope = self.scope();
            self.append(ConversationActivityFact::TurnStarted { scope });
        }
    }

    fn scope(&self) -> ConversationActivityScope {
        ConversationActivityScope {
            conversation_id: CONVERSATION.into(),
            run_id: "run-a".into(),
            turn_id: self.turn.clone(),
            host_epoch: HostEpoch(1),
            cursor: 0,
        }
    }

    fn append(&mut self, fact: ConversationActivityFact) {
        self.facts += 1;
        let mut input = batch(self.turn.clone());
        input.activity_event_id = Some(format!("fact-{}", self.facts));
        input.activity = Some(fact);
        let mut connection = self.ledger.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        crate::sqlite::normalized_session_activity::append(&transaction, &input).unwrap();
        transaction.commit().unwrap();
    }

    fn call(&mut self, id: &str, name: &str, input: &Value, parent: Option<&str>) {
        for (phase, input) in [
            (ToolPhase::Started, Some(input.clone())),
            (ToolPhase::Completed, None),
        ] {
            let fact = ConversationActivityFact::ToolActivity {
                scope: self.scope(),
                activity: ToolActivity {
                    tool_use_id: id.into(),
                    tool_name: name.into(),
                    phase,
                    input,
                    output_digest: None,
                    parent_tool_use_id: parent.map(Into::into),
                },
            };
            self.append(fact);
        }
    }

    fn output(&mut self, id: &str, text: &str) {
        let fact = ConversationActivityFact::ToolOutput {
            scope: self.scope(),
            tool_use_id: id.into(),
            text: text.into(),
            is_partial: false,
            source_lifecycle_event_id: None,
        };
        self.append(fact);
    }

    fn create(&mut self, number: u32, subject: &str) {
        let id = format!("create-{number}");
        self.call(
            &id,
            "TaskCreate",
            &json!({"subject": subject, "description": "Do it"}),
            None,
        );
        self.output(
            &id,
            &format!("Task #{number} created successfully: {subject}"),
        );
    }

    fn update(&mut self, id: &str, number: u32, status: &str) {
        self.call(
            id,
            "TaskUpdate",
            &json!({"taskId": number.to_string(), "status": status}),
            None,
        );
        self.output(id, &format!("Updated task #{number} status"));
    }

    fn todos(&mut self, id: &str, items: &[&str]) {
        let todos = items
            .iter()
            .map(|item| json!({"content": item, "status": "pending"}))
            .collect::<Vec<_>>();
        self.call(id, "TodoWrite", &json!({"todos": todos}), None);
    }

    fn window_start(&self) -> u64 {
        self.ledger
            .conversation_turn_cursors(CONVERSATION, None, WINDOW_TURNS)
            .unwrap()
            .turns
            .last()
            .unwrap()
            .first_projection_cursor
    }

    fn carried(&self) -> Vec<String> {
        self.ledger
            .projection_window_carry(CONVERSATION, self.window_start())
            .unwrap()
            .events
            .iter()
            .filter_map(described)
            .collect()
    }
}

fn described(event: &AgentChatProjectionEvent) -> Option<String> {
    let fact = &event.payload["activity"];
    match fact["type"].as_str()? {
        "toolActivity" => {
            let input = &fact["activity"]["input"];
            let name = fact["activity"]["toolName"].as_str()?;
            Some(match name {
                "TaskCreate" => format!("create {}", input["subject"].as_str()?),
                "TaskUpdate" => format!(
                    "update {} {}",
                    input["taskId"].as_str()?,
                    input["status"].as_str()?
                ),
                "TodoWrite" => format!("todos {}", input["todos"].as_array()?.len()),
                name => format!("tool {name}"),
            })
        }
        "toolOutput" => Some(format!("output {}", fact["text"].as_str()?)),
        _ => None,
    }
}

#[test]
fn tasks_created_30_turns_ago_and_updated_5_turns_ago_are_carried() {
    let mut chat = Chat::new();
    chat.create(1, "Fix the parser");
    chat.create(2, "Fix the lexer");
    chat.update("start-1", 1, "in_progress");
    chat.call("read", "Read", &json!({"file_path": "a.rs"}), None);
    chat.output("read", "contents");
    chat.turns(25);
    chat.update("finish-1", 1, "completed");
    chat.turns(5);
    assert_eq!(
        chat.carried(),
        [
            "create Fix the parser",
            "output Task #1 created successfully: Fix the parser",
            "create Fix the lexer",
            "output Task #2 created successfully: Fix the lexer",
            "update 1 in_progress",
        ]
    );
}

#[test]
fn only_the_latest_snapshot_before_the_window_is_carried() {
    let mut chat = Chat::new();
    chat.create(1, "Superseded");
    chat.todos("todo-1", &["a", "b"]);
    chat.todos("todo-2", &["a", "b", "c"]);
    chat.turns(30);
    assert_eq!(chat.carried(), ["todos 3"]);
}

#[test]
fn tasks_created_after_a_snapshot_are_carried_with_it() {
    let mut chat = Chat::new();
    chat.todos("todo-1", &["a", "b"]);
    chat.create(1, "Later");
    chat.turns(30);
    assert_eq!(
        chat.carried(),
        [
            "todos 2",
            "create Later",
            "output Task #1 created successfully: Later",
        ]
    );
}

#[test]
fn a_finished_or_deleted_list_is_carried_with_the_updates_that_ended_it() {
    let mut chat = Chat::new();
    chat.create(1, "Done");
    chat.create(2, "Dropped");
    chat.turns(2);
    chat.update("finish-1", 1, "completed");
    chat.update("delete-2", 2, "deleted");
    chat.turns(30);
    assert_eq!(
        chat.carried()[4..],
        ["update 1 completed", "update 2 deleted"]
    );
}

#[test]
fn a_cleared_snapshot_never_brings_an_older_list_back() {
    let mut chat = Chat::new();
    chat.todos("todo-1", &["a", "b"]);
    chat.turns(2);
    chat.todos("todo-2", &[]);
    chat.turns(30);
    assert_eq!(chat.carried(), ["todos 0"]);
}

#[test]
fn a_subagents_own_tasks_are_not_the_conversations_list() {
    let mut chat = Chat::new();
    chat.call(
        "child",
        "TaskCreate",
        &json!({"subject": "Child work"}),
        Some("agent-1"),
    );
    chat.output("child", "Task #1 created successfully: Child work");
    chat.turns(30);
    assert!(chat.carried().is_empty());
}

#[test]
fn a_long_update_history_carries_the_create_and_only_the_latest_status() {
    let mut chat = Chat::new();
    chat.create(1, "First");
    for step in 0..600 {
        chat.update(&format!("update-{step}"), 1, "in_progress");
    }
    chat.update("finish-1", 1, "completed");
    chat.turns(30);
    assert_eq!(
        chat.carried(),
        [
            "create First",
            "output Task #1 created successfully: First",
            "update 1 completed",
        ]
    );
}

#[test]
fn a_task_is_carried_whole_or_not_at_all() {
    let mut chat = Chat::new();
    for number in 1..=300 {
        chat.create(number, &format!("Task {number}"));
    }
    for number in 1..=300 {
        chat.update(&format!("start-{number}"), number, "in_progress");
    }
    chat.turns(30);
    let carried = chat.carried();
    assert!(carried.len() <= 512, "{}", carried.len());
    let created = carried
        .iter()
        .filter_map(|fact| fact.strip_prefix("create Task "))
        .collect::<Vec<_>>();
    let updated = carried
        .iter()
        .filter_map(|fact| fact.strip_prefix("update ")?.strip_suffix(" in_progress"))
        .collect::<Vec<_>>();
    assert!(!created.is_empty());
    assert_eq!(created.last(), Some(&"300"));
    assert_eq!(created, updated);
}

#[test]
fn an_update_that_changes_nothing_in_the_list_is_not_carried() {
    let mut chat = Chat::new();
    chat.create(1, "First");
    chat.call(
        "note",
        "TaskUpdate",
        &json!({"taskId": "1", "description": "More detail"}),
        None,
    );
    chat.update("orphan", 9, "completed");
    chat.turns(30);
    assert_eq!(chat.carried().len(), 2);
}

#[test]
fn an_existing_ledger_starts_without_task_facts_and_records_new_ones() {
    let mut chat = Chat::new();
    chat.create(1, "Before the upgrade");
    {
        let mut connection = chat.ledger.lock().unwrap();
        connection
            .execute_batch("DROP TABLE agent_chat_task_facts")
            .unwrap();
        crate::sqlite::fresh_schema::apply(&mut connection).unwrap();
    }
    chat.create(2, "After the upgrade");
    chat.turns(30);
    assert_eq!(
        chat.carried(),
        [
            "create After the upgrade",
            "output Task #2 created successfully: After the upgrade",
        ]
    );
}

#[test]
fn a_restore_brings_back_the_list_of_the_turns_it_kept() {
    let mut chat = Chat::new();
    chat.todos("todo-1", &["a", "b"]);
    chat.turns(1);
    chat.create(1, "Kept");
    chat.turns(1);
    chat.update("finish-1", 1, "completed");
    chat.todos("todo-2", &["a", "b", "c"]);
    chat.ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES (?1, ?2)",
            [chat.turn.as_str(), CONVERSATION],
        )
        .unwrap();
    chat.turns(30);
    assert_eq!(
        chat.carried(),
        [
            "todos 2",
            "create Kept",
            "output Task #1 created successfully: Kept",
        ]
    );
}

#[test]
fn the_summary_carries_open_tasks_and_its_completion_until_the_list_is_deleted() {
    use gent_ports::AgentChatReadLedger;
    use gent_types::{AgentChatOpenTask, AgentChatOpenTaskState, AgentChatOpenTasks};
    let mut chat = Chat::new();
    let summaries = |chat: &Chat| -> i64 {
        chat.ledger
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'summary'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let open_tasks = |chat: &Chat| {
        chat.ledger
            .read_agent_chat_summary(CONVERSATION)
            .unwrap()
            .open_tasks
    };
    chat.create(1, "Ship");
    chat.create(2, "Test");
    chat.create(3, "Plan");
    chat.update("start-1", 1, "in_progress");
    chat.update("finish-3", 3, "completed");
    let announced = summaries(&chat);
    assert_eq!(
        open_tasks(&chat),
        Some(AgentChatOpenTasks {
            done: 1,
            total: 3,
            items: vec![
                AgentChatOpenTask {
                    subject: "Ship".into(),
                    state: AgentChatOpenTaskState::InProgress,
                },
                AgentChatOpenTask {
                    subject: "Test".into(),
                    state: AgentChatOpenTaskState::Pending,
                },
            ],
        })
    );
    chat.update("finish-1", 1, "completed");
    chat.update("finish-2", 2, "completed");
    assert!(summaries(&chat) > announced);
    assert_eq!(
        open_tasks(&chat),
        Some(AgentChatOpenTasks {
            done: 3,
            total: 3,
            items: Vec::new(),
        })
    );
    for number in 1..=3 {
        chat.update(&format!("delete-{number}"), number, "deleted");
    }
    assert_eq!(open_tasks(&chat), None);
}
