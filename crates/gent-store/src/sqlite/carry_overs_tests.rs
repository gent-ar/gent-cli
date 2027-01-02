use std::collections::BTreeMap;

use gent_core::carry_over_prompt;
use gent_ports::{
    AgentChatArchiveLedger, AgentChatCheckpointLedger, AgentChatPromptLedger, AgentChatReadLedger,
    AgentChatWorkspaceLedger, ConversationStateLedger, LedgerError,
};
use gent_types::*;
use serde_json::{Value, json};

use crate::SqliteLedger;
use crate::sqlite::normalized_session_ledger_tests::batch;

const HOST: HostEpoch = HostEpoch(1);

struct World {
    ledger: SqliteLedger,
    turns: BTreeMap<String, (String, String)>,
    steps: u64,
}

fn id(conversation: &str) -> AgentChatConversationId {
    AgentChatConversationId(conversation.into())
}

impl World {
    fn new() -> Self {
        Self {
            ledger: SqliteLedger::in_memory().unwrap(),
            turns: BTreeMap::new(),
            steps: 0,
        }
    }

    fn step(&mut self) -> u64 {
        self.steps += 1;
        self.steps
    }

    fn sql(&self, statement: &str) {
        self.ledger
            .lock()
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    fn count(&self, query: &str) -> u64 {
        self.ledger
            .lock()
            .unwrap()
            .query_row(query, [], |row| row.get(0))
            .unwrap()
    }

    fn conversation(&mut self, name: &str) {
        self.ledger
            .create_agent_chat_conversation_in_workspace(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId(format!("create-{name}")),
                    idempotency_key: format!("create-{name}"),
                    host_epoch: HOST,
                    conversation_id: id(name),
                    run_id: AgentChatRunId(format!("run-{name}")),
                    selection: AgentChatSelection {
                        provider: AgentChatProvider::Claude,
                        model: "sonnet".into(),
                        effort: AgentChatEffort::High,
                        mode: AgentChatMode::Plan,
                    },
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            )
            .unwrap();
        self.turn(name);
    }

    fn turn(&mut self, conversation: &str) -> String {
        let key = format!("prompt-{}", self.step());
        let saved = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(key.clone()),
                receipt_id: ReceiptId(key),
                host_epoch: HOST,
                conversation_id: id(conversation),
                disposition: AgentChatPromptDisposition::Send,
                text: "secret transcript text".into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        let turn = saved.message.turn_id;
        self.turns
            .insert(conversation.into(), (turn.clone(), saved.run_id.0));
        self.end_turn(&turn);
        turn
    }

    fn end_turn(&self, turn: &str) {
        self.sql(&format!(
            "UPDATE turns SET phase = 'completed' WHERE turn_id = '{turn}'"
        ));
    }

    fn adopt(&mut self, conversation: &str) -> String {
        let (turn, run) = self
            .ledger
            .lock()
            .unwrap()
            .query_row(
                "SELECT turn_id, run_id FROM turns WHERE conversation_id = ?1 ORDER BY sequence DESC LIMIT 1",
                [conversation],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        self.turns.insert(conversation.into(), (turn.clone(), run));
        self.end_turn(&turn);
        turn
    }

    fn append(
        &mut self,
        conversation: &str,
        fact: impl Fn(ConversationActivityScope) -> ConversationActivityFact,
    ) {
        let step = self.step();
        let (turn, run) = self.turns[conversation].clone();
        let mut input = batch(turn.clone());
        input.conversation_id = conversation.into();
        input.run_id.clone_from(&run);
        input.activity_event_id = Some(format!("fact-{step}"));
        input.activity = Some(fact(ConversationActivityScope {
            conversation_id: conversation.into(),
            run_id: run,
            turn_id: turn,
            host_epoch: HOST,
            cursor: 0,
        }));
        let mut connection = self.ledger.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        crate::sqlite::normalized_session_activity::append(&transaction, &input).unwrap();
        transaction.commit().unwrap();
    }

    fn call(&mut self, conversation: &str, call: &str, name: &str, input: &Value) {
        self.append(conversation, |scope| {
            ConversationActivityFact::ToolActivity {
                scope,
                activity: ToolActivity {
                    tool_use_id: call.into(),
                    tool_name: name.into(),
                    phase: ToolPhase::Started,
                    input: Some(input.clone()),
                    output_digest: None,
                    parent_tool_use_id: None,
                },
            }
        });
    }

    fn create(&mut self, conversation: &str, number: u32, subject: &str) {
        let call = format!("{conversation}-create-{number}");
        self.call(
            conversation,
            &call,
            "TaskCreate",
            &json!({"subject": subject}),
        );
        self.append(conversation, |scope| ConversationActivityFact::ToolOutput {
            scope,
            tool_use_id: call.clone(),
            text: format!("Task #{number} created successfully: {subject}"),
            is_partial: false,
            source_lifecycle_event_id: None,
        });
    }

    fn update(&mut self, conversation: &str, number: u32, status: &str) {
        let call = format!("{conversation}-update-{}", self.steps);
        let input = json!({"taskId": number.to_string(), "status": status});
        self.call(conversation, &call, "TaskUpdate", &input);
    }

    fn todos(&mut self, conversation: &str, items: &[(&str, &str)]) {
        let call = format!("{conversation}-todos-{}", self.steps);
        let todos: Vec<_> = items
            .iter()
            .map(|(content, status)| json!({"content": content, "status": status}))
            .collect();
        self.call(conversation, &call, "TodoWrite", &json!({ "todos": todos }));
    }

    fn try_carry(
        &self,
        source: &str,
        receipt: &str,
    ) -> Result<(Receipt, AgentChatConversationId, AgentChatRunId), LedgerError> {
        self.ledger
            .carry_over_open_tasks(&ReceiptId(receipt.into()), HOST, &id(source))
    }

    fn carry(&mut self, source: &str) -> String {
        let receipt = format!("carry-{}", self.step());
        let target = self.try_carry(source, &receipt).unwrap().1.0;
        self.adopt(&target);
        target
    }

    fn summary(&self, conversation: &str) -> AgentChatConversationSummary {
        self.ledger.read_agent_chat_summary(conversation).unwrap()
    }

    fn open(&self, conversation: &str) -> Vec<String> {
        self.summary(conversation)
            .open_tasks
            .map(|tasks| tasks.items.into_iter().map(|task| task.subject).collect())
            .unwrap_or_default()
    }

    fn carried_to(&self, conversation: &str) -> Option<String> {
        let target = self.summary(conversation).carried_to;
        target.map(|target| target.conversation_id)
    }

    fn carried_from(&self, conversation: &str) -> Option<String> {
        let source = self.summary(conversation).carried_from;
        source.map(|source| source.conversation_id)
    }

    fn deltas(&self, conversation: &str) -> u64 {
        self.count(&format!(
            "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'summary' AND conversation_id = '{conversation}'"
        ))
    }

    fn rename(&mut self, conversation: &str, title: &str) {
        let receipt = ReceiptId(format!("rename-{}", self.step()));
        self.ledger
            .rename_agent_chat_conversation(&receipt, HOST, &id(conversation), Some(title))
            .unwrap();
    }

    fn delete(&mut self, conversation: &str) {
        let receipt = ReceiptId(format!("delete-{}", self.step()));
        self.ledger
            .archive_agent_chat_conversation(&receipt, HOST, &id(conversation))
            .unwrap();
    }

    fn checkpoint(&mut self, conversation: &str, boundary: AgentChatCheckpointBoundary) -> String {
        let step = self.step();
        let (turn, run) = self.turns[conversation].clone();
        self.ledger
            .save_turn_checkpoint(
                &AgentChatTurnCheckpointCapture {
                    checkpoint_id: format!("checkpoint-{step}"),
                    host_epoch: HOST,
                    conversation_id: id(conversation),
                    run_id: AgentChatRunId(run),
                    turn_id: Some(turn),
                    boundary,
                    during_turn_id: None,
                    restoring_checkpoint_id: None,
                    changed_files: vec![],
                    changed_files_truncated: false,
                    created_at_unix_ms: step,
                },
                25,
            )
            .unwrap()
            .checkpoint_id
    }

    fn restore(&mut self, conversation: &str, checkpoint: &str) {
        let key = format!("restore-{}", self.step());
        self.ledger
            .settle_checkpoint_restore(
                &AgentChatCheckpointRestore {
                    request_id: AgentChatRequestId(key.clone()),
                    receipt_id: ReceiptId(key.clone()),
                    host_epoch: HOST,
                    conversation_id: id(conversation),
                    checkpoint_id: checkpoint.into(),
                    restore_files: false,
                    restore_files_confirmation: None,
                },
                &key,
                &AgentChatRunId(format!("run-{key}")),
                &AgentChatCheckpointFiles::untouched(AgentChatCheckpointFileRestore::NotRequested),
            )
            .unwrap();
    }
}

fn source() -> World {
    let mut world = World::new();
    world.conversation("a");
    world.create("a", 1, "Write the parser");
    world.create("a", 2, "Test the parser");
    world.create("a", 3, "Read the spec");
    world.update("a", 3, "completed");
    world
}

#[test]
fn the_target_keeps_the_place_selection_account_and_configuration_of_its_source() {
    let mut world = source();
    world.sql(
        "INSERT INTO provider_accounts (account_id, provider, label, created_at_unix_ms) VALUES ('work', 'claude', 'Work', 1);
         INSERT INTO agent_chat_run_accounts VALUES ('run-a', 'work');
         INSERT INTO agent_chat_conversation_worktrees (conversation_id, execution_path, branch) VALUES ('a', '/workspace/tree', 'gent/tree');
         INSERT INTO agent_chat_conversation_configs (conversation_id, revision, system_prompt) VALUES ('a', 1, 'old'), ('a', 2, 'new');",
    );
    let target = world.carry("a");
    let (from, to) = (world.summary("a"), world.summary(&target));
    assert_eq!(to.workspace_path, from.workspace_path);
    assert_eq!(to.worktree, from.worktree);
    assert!(to.worktree.is_some());
    assert_eq!(to.selection, from.selection);
    assert_eq!(to.account_id.as_deref(), Some("work"));
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM agent_chat_conversation_configs WHERE conversation_id = '{target}' AND system_prompt = 'new'"
        )),
        1
    );
}

#[test]
fn a_failed_first_prompt_leaves_no_conversation_and_no_carry_over() {
    let mut world = source();
    world.create("a", 4, &"x".repeat(1_048_577));
    let error = world.try_carry("a", "too-large").unwrap_err();
    assert!(
        matches!(
            error,
            LedgerError::Rejected(AgentChatRejection::PromptTooLarge)
        ),
        "{error:?}"
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM agent_chat_conversations"),
        1
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM agent_chat_carry_overs"),
        0
    );
    assert_eq!(world.summary("a").carried_to, None);
    world.update("a", 4, "completed");
    world.try_carry("a", "too-large").unwrap();
}

#[test]
fn repeated_and_concurrent_requests_return_one_target() {
    let world = source();
    let targets: Vec<_> = std::thread::scope(|scope| {
        let requests: Vec<_> = (0..8)
            .map(|index| {
                let ledger = world.ledger.clone();
                scope.spawn(move || {
                    ledger
                        .carry_over_open_tasks(&ReceiptId(format!("carry-{index}")), HOST, &id("a"))
                        .unwrap()
                })
            })
            .collect();
        requests
            .into_iter()
            .map(|request| request.join().unwrap())
            .collect()
    });
    assert!(
        targets
            .iter()
            .all(|(_, target, run)| (target, run) == (&targets[0].1, &targets[0].2))
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM agent_chat_conversations"),
        2
    );
    let replay = world.try_carry("a", "carry-0").unwrap();
    assert_eq!(replay.1, targets[0].1);
}

#[test]
fn tasks_added_after_a_carry_over_move_to_a_new_target() {
    let mut world = source();
    let first = world.carry("a");
    let turn = world.turn("a");
    world.sql(&format!(
        "UPDATE turns SET phase = 'active', host_epoch = 1 WHERE turn_id = '{turn}'"
    ));
    assert_eq!(world.try_carry("a", "running").unwrap().1.0, first);
    world.create("a", 4, "Later task");
    assert!(matches!(
        world.try_carry("a", "running-later"),
        Err(LedgerError::Rejected(
            AgentChatRejection::CarryOverSourceRunning
        ))
    ));
    world.end_turn(&turn);
    let second = world.carry("a");
    assert_ne!(first, second);
    assert_eq!(world.open(&second), ["Later task"]);
    assert_eq!(world.open(&first), ["Write the parser", "Test the parser"]);
    assert_eq!(world.open("a"), Vec::<String>::new());
    assert_eq!(world.carried_to("a"), Some(second.clone()));
    assert_eq!(world.try_carry("a", "again").unwrap().1.0, second);
    assert_eq!(world.try_carry("a", "running").unwrap().1.0, second);
    world.delete(&second);
    assert_eq!(world.open("a"), ["Later task"]);
    assert_eq!(world.carried_to("a"), Some(first.clone()));
    let third = world.carry("a");
    world.delete(&first);
    assert_eq!(world.open("a"), ["Write the parser", "Test the parser"]);
    assert_eq!(world.carried_to("a"), Some(third));
}

#[test]
fn a_source_has_moved_until_a_new_turn_starts_on_it() {
    let mut world = source();
    let start = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    let first = world.carry("a");
    let moved = |world: &World, source: &str| world.summary(source).carried_to.unwrap().moved;
    let wire = |world: &World| {
        serde_json::to_value(world.summary("a")).unwrap()["carriedTo"]
            .get("moved")
            .cloned()
    };
    assert_eq!(wire(&world), Some(json!(true)));
    world.turn(&first);
    assert!(moved(&world, "a"));
    let before = world.deltas("a");
    let turn = world.turn("a");
    assert!(world.deltas("a") > before);
    assert_eq!(wire(&world), None);
    world.sql(&format!(
        "UPDATE turns SET phase = 'cancelled' WHERE turn_id = '{turn}'"
    ));
    assert!(moved(&world, "a"));
    world.turn("a");
    world.create("a", 4, "Later task");
    assert!(!moved(&world, "a"));
    let second = world.carry("a");
    assert!(moved(&world, "a"));
    world.delete(&second);
    assert_eq!(world.carried_to("a"), Some(first.clone()));
    assert!(!moved(&world, "a"));
    world.restore("a", &start);
    assert!(moved(&world, "a"));
    let last = world.carry(&first);
    world.delete(&first);
    assert_eq!(world.carried_to("a"), Some(last));
    assert!(moved(&world, "a"));
    world.turn("a");
    assert!(!moved(&world, "a"));
}

#[test]
fn a_replayed_receipt_returns_the_target_it_created() {
    let mut world = source();
    let first = world.try_carry("a", "first").unwrap();
    world.create("a", 4, "Later task");
    let second = world.try_carry("a", "second").unwrap();
    assert_ne!(first.1, second.1);
    let replayed = world.try_carry("a", "first").unwrap();
    assert_eq!((replayed.1, replayed.2), (first.1, first.2));
}

#[test]
fn two_connections_carry_the_later_tasks_into_one_target() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let mut world = World {
        ledger: SqliteLedger::open(&path).unwrap(),
        ..World::new()
    };
    world.conversation("a");
    world.create("a", 1, "Write the parser");
    let first = world.carry("a");
    world.create("a", 2, "Later task");
    let other = SqliteLedger::open(&path).unwrap();
    let start = std::sync::Barrier::new(8);
    let targets: Vec<_> = std::thread::scope(|scope| {
        let requests: Vec<_> = (0..8)
            .map(|index| {
                let ledger = if index % 2 == 0 {
                    &world.ledger
                } else {
                    &other
                }
                .clone();
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    ledger
                        .carry_over_open_tasks(&ReceiptId(format!("later-{index}")), HOST, &id("a"))
                        .unwrap()
                        .1
                        .0
                })
            })
            .collect();
        requests
            .into_iter()
            .map(|request| request.join().unwrap())
            .collect()
    });
    assert!(targets.iter().all(|target| target == &targets[0]));
    assert_ne!(targets[0], first);
    assert_eq!(world.open(&targets[0]), ["Later task"]);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM agent_chat_conversations"),
        3
    );
}

#[test]
fn deleting_the_middle_reopens_only_what_the_end_does_not_hold() {
    let mut world = source();
    let middle = world.carry("a");
    world.create(&middle, 1, "Write the parser");
    world.create(&middle, 2, "Test the parser");
    world.update(&middle, 2, "completed");
    let last = world.carry(&middle);
    assert_eq!(world.open(&last), ["Write the parser"]);
    assert_eq!(world.carried_to("a"), Some(middle.clone()));
    let before = (world.deltas("a"), world.deltas(&last));
    world.delete(&middle);
    assert!(world.deltas("a") > before.0);
    assert!(world.deltas(&last) > before.1);
    assert_eq!(world.open("a"), ["Test the parser"]);
    assert_eq!(world.carried_to("a"), Some(last.clone()));
    assert_eq!(world.carried_from(&last), Some("a".into()));
    let next = world.carry("a");
    assert_eq!(world.open(&next), ["Test the parser"]);
    assert_eq!(world.open("a"), Vec::<String>::new());
    let before = world.deltas("a");
    world.delete(&last);
    assert!(world.deltas("a") > before);
    assert_eq!(world.open("a"), ["Write the parser"]);
    assert_eq!(world.carried_to("a"), Some(next));
}

#[test]
fn a_chain_with_every_middle_deleted_still_joins_its_ends() {
    let mut world = source();
    let mut chain = vec!["a".to_owned()];
    for _ in 0..4 {
        let next = world.carry(chain.last().unwrap());
        chain.push(next);
    }
    for middle in &chain[1..4] {
        world.delete(middle);
    }
    let last = &chain[4];
    assert_eq!(world.open("a"), Vec::<String>::new());
    assert_eq!(world.carried_to("a").as_ref(), Some(last));
    assert_eq!(world.carried_from(last), Some("a".into()));
    let before = world.deltas("a");
    world.rename(last, "Renamed");
    assert!(world.deltas("a") > before);
}

#[test]
fn an_end_that_holds_none_of_the_first_tasks_is_not_carried_from_it() {
    let mut world = source();
    let middle = world.carry("a");
    world.create(&middle, 1, "Unrelated task");
    let last = world.carry(&middle);
    world.delete(&middle);
    assert_eq!(world.open("a"), ["Write the parser", "Test the parser"]);
    assert_eq!(world.carried_to("a"), None);
    assert_eq!(world.carried_from(&last), None);
    assert_eq!(world.open(&last), ["Unrelated task"]);
}

#[test]
fn a_recarried_list_entry_stays_with_its_new_target_when_the_list_is_rewritten() {
    let mut world = World::new();
    world.conversation("a");
    world.todos("a", &[("one", "pending")]);
    let first = world.carry("a");
    world.delete(&first);
    world.carry("a");
    world.todos("a", &[("one", "in_progress")]);
    assert_eq!(world.open("a"), Vec::<String>::new());
}

#[test]
fn a_running_finished_empty_or_missing_source_is_refused_with_its_own_code() {
    let mut world = source();
    let refused = |world: &World, source: &str| match world.try_carry(source, "refused") {
        Err(LedgerError::Rejected(rejection)) => rejection.code(),
        other => panic!("{other:?}"),
    };
    let turn = world.turns["a"].0.clone();
    world.sql("UPDATE turns SET phase = 'active', host_epoch = 1");
    assert_eq!(refused(&world, "a"), "carryOverSourceRunning");
    world.end_turn(&turn);
    world.update("a", 1, "completed");
    world.update("a", 2, "deleted");
    assert_eq!(refused(&world, "a"), "carryOverNoOpenTasks");
    world.conversation("empty");
    assert_eq!(refused(&world, "empty"), "carryOverNoOpenTasks");
    assert_eq!(refused(&world, "missing"), "conversationNotFound");
    world.create("a", 4, "Another");
    world.delete("a");
    assert_eq!(refused(&world, "a"), "conversationNotFound");
}

#[test]
fn the_first_prompt_lists_the_open_tasks_and_the_title_only() {
    let mut world = source();
    world.rename("a", "Parser work");
    let target = world.carry("a");
    let text: String = world
        .ledger
        .lock()
        .unwrap()
        .query_row(
            "SELECT text FROM conversation_messages WHERE conversation_id = ?1",
            [&target],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        text,
        "Continue the open tasks carried over from \"Parser work\":\n- Write the parser\n- Test the parser\n\nKeep them in your task list."
    );
    assert!(
        carry_over_prompt(None, &[])
            .starts_with("Continue the open tasks carried over from an earlier conversation:")
    );
}

#[test]
fn both_summaries_name_each_other_and_follow_renames_with_deltas() {
    let mut world = source();
    world.rename("a", "Parser work");
    let before = world.deltas("a");
    let target = world.carry("a");
    assert!(world.deltas("a") > before);
    let reference = |conversation: &str, title: Option<&str>| {
        Some(ConversationReference {
            conversation_id: conversation.into(),
            title: title.map(str::to_owned),
        })
    };
    let carried_to = |title: Option<&str>| {
        Some(CarriedTo {
            conversation_id: target.clone(),
            title: title.map(str::to_owned),
            moved: true,
        })
    };
    assert_eq!(world.summary("a").carried_to, carried_to(None));
    assert_eq!(world.summary("a").carried_from, None);
    assert_eq!(
        world.summary(&target).carried_from,
        reference("a", Some("Parser work"))
    );
    let before = world.deltas("a");
    world.rename(&target, "Parser, continued");
    assert!(world.deltas("a") > before);
    assert_eq!(
        world.summary("a").carried_to,
        carried_to(Some("Parser, continued"))
    );
    let before = world.deltas(&target);
    world.rename("a", "Old parser");
    assert!(world.deltas(&target) > before);
    let before = world.deltas(&target);
    world.delete("a");
    assert!(world.deltas(&target) > before);
    assert_eq!(world.summary(&target).carried_from, None);
    assert_eq!(world.open(&target).len(), 2);
}

#[test]
fn carried_tasks_leave_the_source_and_later_ones_still_count() {
    let mut world = source();
    world.carry("a");
    let tasks = world.summary("a").open_tasks.unwrap();
    assert_eq!((tasks.done, tasks.total), (1, 1));
    assert!(tasks.items.is_empty());
    world.create("a", 4, "Write the parser");
    assert_eq!(world.open("a"), ["Write the parser"]);
    world.update("a", 2, "in_progress");
    assert_eq!(world.open("a"), ["Write the parser"]);
}

#[test]
fn a_renamed_carried_task_reappears() {
    let mut world = source();
    world.carry("a");
    world.call(
        "a",
        "rename",
        "TaskUpdate",
        &json!({"taskId": "1", "subject": "Write the lexer"}),
    );
    assert_eq!(world.open("a"), ["Write the lexer"]);
}

#[test]
fn a_rewritten_list_matches_per_task_and_a_dropped_one_counts_when_it_returns() {
    let mut world = World::new();
    world.conversation("a");
    world.todos("a", &[("one", "pending"), ("two", "in_progress")]);
    world.carry("a");
    assert_eq!(world.open("a"), Vec::<String>::new());
    world.todos(
        "a",
        &[("one", "pending"), ("two", "pending"), ("one", "pending")],
    );
    assert_eq!(world.open("a"), ["one"]);
    world.todos("a", &[("one", "completed"), ("two", "pending")]);
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    assert_eq!(world.open("a"), ["one"]);
}

#[test]
fn deleting_the_target_reopens_the_source_and_allows_a_new_carry_over() {
    let mut world = source();
    let first = world.carry("a");
    world
        .ledger
        .change_conversation_state(
            &ReceiptId("archive".into()),
            HOST,
            &id(&first),
            &AgentChatConversationStateChange::Archive,
            1,
        )
        .unwrap();
    assert!(world.summary("a").carried_to.is_some());
    assert_eq!(world.open("a").len(), 0);
    let before = world.deltas("a");
    world.delete(&first);
    assert!(world.deltas("a") > before);
    assert_eq!(world.summary("a").carried_to, None);
    assert_eq!(world.open("a").len(), 2);
    let second = world.carry("a");
    assert_ne!(first, second);
    assert_eq!(
        world.summary("a").carried_to.unwrap().conversation_id,
        second
    );
}

#[test]
fn a_withdrawn_first_prompt_reopens_the_source() {
    let mut world = source();
    let target = world.carry("a");
    let before = world.deltas("a");
    world.sql(&format!(
        "UPDATE turns SET phase = 'cancelled' WHERE conversation_id = '{target}'"
    ));
    assert!(world.deltas("a") > before);
    assert_eq!(world.summary("a").carried_to, None);
    assert_eq!(world.open("a").len(), 2);
    assert_eq!(world.summary(&target).carried_from, None);
    assert_eq!(world.open(&target).len(), 0);
}

#[test]
fn restoring_the_first_prompt_away_reopens_the_source_until_it_is_undone() {
    let mut world = source();
    let target = world.carry("a");
    let start = world.checkpoint(&target, AgentChatCheckpointBoundary::TurnStart);
    let end = world.checkpoint(&target, AgentChatCheckpointBoundary::TurnEnd);
    let before = world.deltas("a");
    world.restore(&target, &start);
    assert!(world.deltas("a") > before);
    assert_eq!(world.open("a").len(), 2);
    assert_eq!(world.open(&target).len(), 0);
    let before = world.deltas("a");
    world.restore(&target, &end);
    assert!(world.deltas("a") > before);
    assert_eq!(world.open("a").len(), 0);
    assert_eq!(world.open(&target).len(), 2);
}

#[test]
fn the_target_shows_the_carried_tasks_until_it_has_its_own_list() {
    let mut world = source();
    let target = world.carry("a");
    let tasks = world.summary(&target).open_tasks.unwrap();
    assert_eq!((tasks.done, tasks.total), (0, 2));
    assert!(
        tasks
            .items
            .iter()
            .all(|task| task.state == AgentChatOpenTaskState::Pending)
    );
    world.create(&target, 1, "My own task");
    assert_eq!(world.open(&target), ["My own task"]);
    assert_eq!(world.open("a").len(), 0);
}

#[test]
fn chains_carry_inherited_and_own_tasks_past_the_link_depth() {
    let mut world = source();
    let mut chain = vec!["a".to_owned()];
    for _ in 0..=MAX_CONVERSATION_LINK_DEPTH {
        let next = world.carry(chain.last().unwrap());
        chain.push(next);
    }
    let (last, earlier) = chain.split_last().unwrap();
    assert!(earlier.iter().all(|source| world.open(source).is_empty()));
    assert_eq!(world.open(last), ["Write the parser", "Test the parser"]);
    assert!(
        world
            .ledger
            .conversation_history_readable(last, "a")
            .unwrap()
    );
    assert!(
        !world
            .ledger
            .conversation_history_readable("a", last)
            .unwrap()
    );
    world.delete(last);
    assert_eq!(world.open(earlier.last().unwrap()).len(), 2);
}

#[test]
fn a_middle_conversation_that_plans_carried_tasks_again_shows_them() {
    let mut world = source();
    let middle = world.carry("a");
    let last = world.carry(&middle);
    world.create(&middle, 1, "Write the parser");
    assert_eq!(world.open(&middle), ["Write the parser"]);
    assert_eq!(world.open(&last).len(), 2);
}

#[test]
fn neither_side_waits_for_wakes_or_deletes_the_other() {
    let mut world = source();
    let target = world.try_carry("a", "carry").unwrap().1.0;
    for table in [
        "agent_chat_conversation_links",
        "agent_chat_conversation_wakes",
    ] {
        assert_eq!(world.count(&format!("SELECT COUNT(*) FROM {table}")), 0);
    }
    assert!(world.summary("a").live_turn.is_none());
    assert_eq!(
        world.count("SELECT COUNT(*) FROM conversation_messages WHERE conversation_id = 'a'"),
        1
    );
    world.delete("a");
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM archived_conversations WHERE conversation_id = '{target}'"
        )),
        0
    );
}

#[test]
fn restoring_the_source_keeps_its_carry_over_and_counts_what_is_planned_again() {
    let mut world = World::new();
    world.conversation("a");
    world.todos("a", &[("one", "pending")]);
    let before_two = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.turn("a");
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    let target = world.carry("a");
    world.restore("a", &before_two);
    assert_eq!(
        world.summary("a").carried_to.unwrap().conversation_id,
        target
    );
    assert_eq!(world.open("a").len(), 0);
    world.turn("a");
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    assert_eq!(world.open("a"), ["two"]);
}

#[test]
fn undoing_a_restore_of_the_source_gives_its_tasks_back_to_the_target() {
    let mut world = World::new();
    world.conversation("a");
    let empty = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.turn("a");
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    let planned = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    let target = world.carry("a");
    world.restore("a", &empty);
    assert_eq!(world.open("a"), Vec::<String>::new());
    world.restore("a", &planned);
    assert_eq!(world.open("a"), Vec::<String>::new());
    assert_eq!(world.open(&target), ["one", "two"]);
    assert_eq!(world.try_carry("a", "again").unwrap().1.0, target);
    world.restore("a", &empty);
    world.turn("a");
    world.todos("a", &[("one", "pending")]);
    assert_eq!(world.open("a"), ["one"]);
    let replanned = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.turn("a");
    world.restore("a", &replanned);
    assert_eq!(world.open("a"), ["one"]);
}

#[test]
fn undoing_a_restore_keeps_what_was_planned_again_open() {
    let mut world = World::new();
    world.conversation("a");
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    let planned = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.carry("a");
    world.turn("a");
    world.todos("a", &[("one", "completed"), ("two", "pending")]);
    world.turn("a");
    world.todos("a", &[("one", "pending"), ("two", "pending")]);
    assert_eq!(world.open("a"), ["one"]);
    let again = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.restore("a", &planned);
    assert_eq!(world.open("a"), Vec::<String>::new());
    world.restore("a", &again);
    assert_eq!(world.open("a"), ["one"]);
}

#[test]
fn restoring_created_tasks_and_undoing_it_keeps_them_with_the_target() {
    let mut world = World::new();
    world.conversation("a");
    let empty = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.turn("a");
    world.create("a", 1, "Write the parser");
    let planned = world.checkpoint("a", AgentChatCheckpointBoundary::TurnEnd);
    world.carry("a");
    world.restore("a", &empty);
    world.restore("a", &planned);
    assert_eq!(world.open("a"), Vec::<String>::new());
    world.create("a", 2, "Write the parser");
    assert_eq!(world.open("a"), ["Write the parser"]);
}

#[test]
fn a_restored_middle_conversation_gives_its_inherited_tasks_back_to_the_end() {
    let mut world = source();
    let middle = world.carry("a");
    let inherited = world.checkpoint(&middle, AgentChatCheckpointBoundary::TurnEnd);
    let last = world.carry(&middle);
    world.turn(&middle);
    world.create(&middle, 1, "Write the parser");
    let planned = world.checkpoint(&middle, AgentChatCheckpointBoundary::TurnEnd);
    assert_eq!(world.open(&middle), ["Write the parser"]);
    world.restore(&middle, &inherited);
    assert_eq!(world.open(&middle), Vec::<String>::new());
    assert_eq!(world.open(&last).len(), 2);
    world.restore(&middle, &planned);
    assert_eq!(world.open(&middle), ["Write the parser"]);
}
