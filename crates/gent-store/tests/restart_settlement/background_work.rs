use std::cell::Cell;

use gent_ports::{
    AgentChatReadLedger, Ledger, NormalizedSessionBatchLedger, RunLifecycleFactLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatBackgroundWork, ConversationActivityFact, DurableTurnPhase, HostEpoch,
    NormalizedLifecycleSignal, NormalizedProviderEvent, NormalizedSessionBatch,
    NormalizedSessionLifecycle, ToolPhase,
};

use super::support::{
    child, child_done, child_tool, conversation, ended, latest, lease, live, tool,
};

const NAME: &str = "row";

struct Fixture {
    ledger: SqliteLedger,
    recorded: Cell<u64>,
    followed: Cell<u64>,
}

impl Fixture {
    fn new(ledger: SqliteLedger) -> Self {
        conversation(&ledger, NAME, 1);
        Self::resumed(ledger)
    }

    fn resumed(ledger: SqliteLedger) -> Self {
        let fixture = Self {
            ledger,
            recorded: Cell::new(0),
            followed: Cell::new(0),
        };
        fixture.pushed();
        fixture
    }

    fn turn(&self, epoch: u64) -> String {
        self.ledger
            .start_provider_turn("conversation-row", "run-row", HostEpoch(epoch))
            .unwrap()
    }

    fn settle(&self, turn: &str, phase: DurableTurnPhase) {
        self.ledger
            .settle_provider_turn(turn, HostEpoch(1), phase)
            .unwrap();
    }

    fn record(&self, fact: ConversationActivityFact) {
        let id = self.recorded.replace(self.recorded.get() + 1);
        let scope = fact.scope().clone();
        let lifecycle = match &fact {
            ConversationActivityFact::SubagentStarted {
                child_id,
                parent_tool_use_id,
                ..
            } => NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ChildStarted {
                    child_id: child_id.clone(),
                    parent_tool_use_id: parent_tool_use_id.clone(),
                },
            },
            _ => NormalizedSessionLifecycle::Signal {
                signal: NormalizedLifecycleSignal::AttentionCleared,
            },
        };
        self.ledger
            .append_normalized_session_batch(&NormalizedSessionBatch {
                coordinator_id: "daemon".into(),
                conversation_id: scope.conversation_id,
                run_id: scope.run_id,
                turn_id: scope.turn_id.clone(),
                host_epoch: scope.host_epoch,
                lifecycle_event_id: format!("lifecycle-{}-{id}", scope.turn_id),
                lifecycle,
                transcript: None,
                activity_event_id: Some(format!("activity-{}-{id}", scope.turn_id)),
                activity: Some(fact),
            })
            .unwrap();
    }

    fn work(&self) -> Option<(u32, u32)> {
        self.ledger
            .read_agent_chat_summary("conversation-row")
            .unwrap()
            .background_work
            .map(|work| (work.commands, work.sub_agents))
    }

    fn wire(&self) -> serde_json::Value {
        serde_json::to_value(
            self.ledger
                .read_agent_chat_summary("conversation-row")
                .unwrap(),
        )
        .unwrap()
    }

    fn pushed(&self) -> bool {
        let changes = self
            .ledger
            .agent_chat_summary_changes(self.followed.get(), 10)
            .unwrap();
        self.followed.set(changes.through_cursor);
        !changes.changes.is_empty()
    }

    fn restart(&self, epoch: u64) {
        self.ledger.close_ingress(HostEpoch(epoch)).unwrap();
        self.ledger.fence_and_open(HostEpoch(epoch)).unwrap();
    }

    fn end_run(&self, phase: ToolPhase) {
        self.ledger
            .end_run_background_work("run-row", phase)
            .unwrap();
    }
}

fn launched(fixture: &Fixture) -> String {
    let turn = fixture.turn(1);
    fixture.record(tool(NAME, &turn, 1, "server", ToolPhase::Started));
    fixture.record(tool(NAME, &turn, 1, "server", ToolPhase::Background));
    fixture.record(child(NAME, &turn, "helper"));
    fixture.settle(&turn, DurableTurnPhase::Completed);
    assert!(fixture.pushed());
    assert_eq!(fixture.work(), Some((1, 1)));
    turn
}

fn phase_of(fixture: &Fixture, id: &str) -> String {
    latest(&fixture.ledger, NAME)
        .into_iter()
        .find(|(seen, _)| seen == id)
        .unwrap()
        .1
}

#[test]
fn a_background_command_counts_until_it_ends_and_both_changes_are_pushed() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = fixture.turn(1);
    fixture.record(tool(NAME, &turn, 1, "server", ToolPhase::Started));
    fixture.pushed();
    assert_eq!(fixture.work(), None);
    assert!(fixture.wire().get("backgroundWork").is_none());

    fixture.record(tool(NAME, &turn, 1, "server", ToolPhase::Background));
    assert!(fixture.pushed());
    fixture.settle(&turn, DurableTurnPhase::Completed);
    fixture.pushed();
    assert_eq!(
        fixture.wire()["backgroundWork"],
        serde_json::json!({"commands": 1})
    );
    assert!(fixture.wire()["liveTurn"].is_null());

    fixture.record(tool(NAME, &turn, 1, "server", ToolPhase::Completed));
    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
    assert!(fixture.wire().get("backgroundWork").is_none());
}

#[test]
fn a_sub_agent_that_outlives_its_parent_turn_counts_until_it_reports_its_end() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = fixture.turn(1);
    fixture.record(child(NAME, &turn, "helper"));
    assert!(fixture.pushed());
    fixture.settle(&turn, DurableTurnPhase::Completed);
    fixture.pushed();
    assert_eq!(
        fixture.wire()["backgroundWork"],
        serde_json::json!({"subAgents": 1})
    );

    fixture.record(child_done(NAME, &turn, "helper"));
    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
}

#[test]
fn a_sub_agent_shown_as_its_own_background_tool_counts_once_and_never_as_a_command() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = fixture.turn(1);
    let mut agent = tool(NAME, &turn, 1, "agent-helper", ToolPhase::Background);
    if let ConversationActivityFact::ToolActivity { activity, .. } = &mut agent {
        activity.tool_name = "Agent".into();
    }
    fixture.record(agent);
    assert_eq!(fixture.work(), Some((0, 1)));
    fixture.record(child(NAME, &turn, "helper"));
    assert_eq!(fixture.work(), Some((0, 1)));
}

#[test]
fn the_end_of_a_provider_process_closes_every_row_it_left_open() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = launched(&fixture);
    fixture.record(child_tool(NAME, &turn, "search", "agent-helper"));
    fixture.pushed();

    fixture.end_run(ToolPhase::Failed);

    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
    assert_eq!(phase_of(&fixture, "server"), "Failed");
    assert_eq!(phase_of(&fixture, "search"), "Failed");
    assert_eq!(phase_of(&fixture, "helper"), "Interrupted");
    assert!(live(&fixture.ledger, NAME).is_empty());
    let rows = latest(&fixture.ledger, NAME);
    fixture.end_run(ToolPhase::Failed);
    assert!(!fixture.pushed());
    assert_eq!(latest(&fixture.ledger, NAME), rows);
}

#[test]
fn two_sub_agents_of_one_call_close_its_open_tool_once() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = launched(&fixture);
    let mut second = child(NAME, &turn, "second");
    if let ConversationActivityFact::SubagentStarted {
        parent_tool_use_id, ..
    } = &mut second
    {
        *parent_tool_use_id = "agent-helper".into();
    }
    fixture.record(second);
    fixture.record(child_tool(NAME, &turn, "search", "agent-helper"));

    fixture.end_run(ToolPhase::Failed);

    assert_eq!(fixture.work(), None);
    for (id, phase) in [
        ("server", "Failed"),
        ("search", "Failed"),
        ("helper", "Interrupted"),
        ("second", "Interrupted"),
    ] {
        assert_eq!(phase_of(&fixture, id), phase);
    }
}

#[test]
fn a_stopped_turn_leaves_none_of_its_sub_agents_running() {
    let fixture = Fixture::new(SqliteLedger::in_memory().unwrap());
    let turn = fixture.turn(1);
    fixture.record(child(NAME, &turn, "helper"));
    fixture.pushed();
    assert_eq!(fixture.work(), Some((0, 1)));

    fixture.settle(&turn, DurableTurnPhase::Interrupted);

    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
    assert_eq!(phase_of(&fixture, "helper"), "Interrupted");
    assert!(live(&fixture.ledger, NAME).is_empty());
}

#[test]
fn a_gentd_restart_pushes_that_nothing_runs_any_more() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let fixture = Fixture::new(SqliteLedger::open(&path).unwrap());
    launched(&fixture);
    let followed = fixture.followed.get();
    drop(fixture);

    let fixture = Fixture::resumed(SqliteLedger::open(&path).unwrap());
    fixture.followed.set(followed);
    fixture.restart(1);

    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
    fixture.restart(2);
    assert!(!fixture.pushed());
}

#[test]
fn a_row_an_older_version_left_open_does_not_count_and_new_work_does() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let fixture = Fixture::new(SqliteLedger::open(&path).unwrap());
    launched(&fixture);
    let followed = fixture.followed.get();
    drop(fixture);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TRIGGER agent_chat_background_work_changed; DROP INDEX conversation_activity_facts_by_background_start;",
        )
        .unwrap();

    let fixture = Fixture::resumed(SqliteLedger::open(&path).unwrap());
    fixture.followed.set(followed);
    fixture.restart(1);

    assert!(fixture.pushed());
    assert_eq!(fixture.work(), None);
    assert_eq!(
        ended(&fixture.ledger, NAME),
        [
            ("helper".to_owned(), "Interrupted".to_owned()),
            ("helper".to_owned(), "Interrupted".to_owned()),
            ("server".to_owned(), "Failed+notice".to_owned()),
        ]
    );
    lease(&fixture.ledger, NAME, 2);
    let turn = fixture.turn(2);
    fixture.pushed();
    fixture.record(tool(NAME, &turn, 2, "watch", ToolPhase::Background));
    assert!(fixture.pushed());
    assert_eq!(fixture.work(), Some((1, 0)));
}

#[test]
fn counts_are_omitted_at_zero_and_read_back() {
    for (work, wire) in [
        ((1, 2), serde_json::json!({"commands": 1, "subAgents": 2})),
        ((3, 0), serde_json::json!({"commands": 3})),
        ((0, 1), serde_json::json!({"subAgents": 1})),
    ] {
        let work = AgentChatBackgroundWork {
            commands: work.0,
            sub_agents: work.1,
        };
        assert_eq!(serde_json::to_value(work).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<AgentChatBackgroundWork>(wire).unwrap(),
            work
        );
    }
}
