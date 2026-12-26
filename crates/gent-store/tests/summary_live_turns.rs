use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatReadLedger, Ledger, NormalizedSessionBatchLedger,
    PendingPermissionLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider, ConversationActivityFact,
    ConversationActivityScope, DurableTurnPhase, HostEpoch, LiveTurnState,
    NormalizedLifecycleSignal, NormalizedSessionBatch, NormalizedSessionLifecycle, TurnPhase,
};

#[path = "unswept_restart/support.rs"]
mod support;
use support::{OWNER, conversation, crash, left_running, permission, prompt, selection, start};

const NAME: &str = "row";
const EPOCH: HostEpoch = HostEpoch(1);

#[derive(Debug, Eq, PartialEq)]
enum Pushed {
    Nothing,
    Idle,
    Live(LiveTurnState),
}

struct Follower {
    ledger: SqliteLedger,
    cursor: u64,
}

impl Follower {
    fn new() -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        conversation(&ledger, NAME);
        let mut follower = Self { ledger, cursor: 0 };
        assert_eq!(follower.pushed(), Pushed::Idle);
        follower
    }

    fn pushed(&mut self) -> Pushed {
        let changes = self
            .ledger
            .agent_chat_summary_changes(self.cursor, 10)
            .unwrap();
        self.cursor = changes.through_cursor;
        let Some(change) = changes.changes.into_iter().next() else {
            return Pushed::Nothing;
        };
        assert_eq!(change.conversation_id, NAME);
        assert_eq!(change.run_id.as_deref(), Some("run-row"));
        self.live().map_or(Pushed::Idle, Pushed::Live)
    }

    fn live(&self) -> Option<LiveTurnState> {
        let summary = self.ledger.read_agent_chat_summary(NAME).unwrap();
        assert_eq!(summary.selection, selection(AgentChatProvider::Codex));
        summary.live_turn.map(|turn| turn.state)
    }

    fn updated_at(&self) -> u64 {
        self.ledger
            .read_agent_chat_summary(NAME)
            .unwrap()
            .updated_at_unix_ms
    }

    fn running(&mut self, request: &str) -> AgentChatPromptSaved {
        prompt(
            &self.ledger,
            NAME,
            request,
            AgentChatPromptDisposition::Send,
            1,
        );
        let started = start(&self.ledger, AgentChatProvider::Codex);
        assert_eq!(self.pushed(), Pushed::Live(LiveTurnState::Running));
        started
    }

    fn settle(&self, saved: &AgentChatPromptSaved, phase: DurableTurnPhase) {
        self.ledger
            .settle_agent_chat_prompt_terminal(&saved.message.message_id, OWNER, EPOCH, phase)
            .unwrap();
    }

    fn root_phase(&self, saved: &AgentChatPromptSaved, id: &str, phase: TurnPhase) {
        self.ledger
            .append_normalized_session_batch(&NormalizedSessionBatch {
                coordinator_id: OWNER.into(),
                conversation_id: NAME.into(),
                run_id: saved.run_id.0.clone(),
                turn_id: saved.message.turn_id.clone(),
                host_epoch: EPOCH,
                lifecycle_event_id: format!("lifecycle-{id}"),
                lifecycle: NormalizedSessionLifecycle::Signal {
                    signal: NormalizedLifecycleSignal::RootPhase {
                        phase: phase.clone(),
                    },
                },
                transcript: None,
                activity_event_id: Some(format!("activity-{id}")),
                activity: Some(ConversationActivityFact::RootPhase {
                    scope: ConversationActivityScope {
                        conversation_id: NAME.into(),
                        run_id: saved.run_id.0.clone(),
                        turn_id: saved.message.turn_id.clone(),
                        host_epoch: EPOCH,
                        cursor: 0,
                    },
                    phase,
                }),
            })
            .unwrap();
    }
}

#[test]
fn every_turn_start_and_end_is_pushed_even_when_the_row_is_already_unread() {
    let mut follower = Follower::new();
    for (request, phase) in [
        ("completed", DurableTurnPhase::Completed),
        ("completed-unread", DurableTurnPhase::Completed),
        ("interrupted", DurableTurnPhase::Interrupted),
        ("cancelled", DurableTurnPhase::Cancelled),
        ("failed", DurableTurnPhase::Failed),
    ] {
        let saved = follower.running(request);
        follower.settle(&saved, phase);
        assert_eq!(follower.pushed(), Pushed::Idle, "{request}");
        assert_eq!(follower.pushed(), Pushed::Nothing, "{request}");
    }
}

#[test]
fn a_pending_request_is_pushed_as_waiting_until_it_is_answered() {
    let mut follower = Follower::new();
    let saved = follower.running("asks");
    for (decision, tool, expected) in [
        ("command", "shell", LiveTurnState::WaitingPermission),
        (
            "question",
            "AskUserQuestion",
            LiveTurnState::WaitingQuestion,
        ),
    ] {
        let mut request = permission(&saved, decision, 1);
        request.request.tool_name = tool.into();
        follower.ledger.save_pending_permission(&request).unwrap();
        assert_eq!(follower.pushed(), Pushed::Live(expected));
        follower
            .ledger
            .settle_pending_permission(&request.binding)
            .unwrap();
        assert_eq!(follower.pushed(), Pushed::Live(LiveTurnState::Running));
    }
}

#[test]
fn a_ledger_written_before_live_turn_summaries_gains_them_on_open() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, NAME);
    drop(ledger);
    let raw = rusqlite::Connection::open(&path).unwrap();
    let triggers = raw
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'agent_chat_live_turn_%'")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!triggers.is_empty());
    for trigger in triggers {
        raw.execute_batch(&format!("DROP TRIGGER {trigger}"))
            .unwrap();
    }
    raw.execute_batch(
        "DROP TRIGGER agent_chat_conversation_state_changed; DROP TRIGGER agent_chat_conversation_created; DROP INDEX agent_chat_projection_events_summaries; DROP VIEW agent_chat_summary_states;",
    )
    .unwrap();
    drop(raw);

    let mut follower = Follower {
        ledger: SqliteLedger::open(&path).unwrap(),
        cursor: 0,
    };
    let saved = follower.running("upgraded");
    follower.settle(&saved, DurableTurnPhase::Interrupted);
    assert_eq!(follower.pushed(), Pushed::Idle);
}

#[test]
fn compaction_is_pushed_when_it_begins_and_ends_and_other_root_phases_are_not() {
    let mut follower = Follower::new();
    let saved = follower.running("compacts");
    follower.root_phase(&saved, "before", TurnPhase::Processing);
    follower.pushed();
    follower.root_phase(&saved, "steady", TurnPhase::Processing);
    assert_eq!(follower.pushed(), Pushed::Nothing);
    follower.root_phase(&saved, "compacting", TurnPhase::Compacting);
    assert_eq!(follower.pushed(), Pushed::Live(LiveTurnState::Compacting));
    follower.root_phase(&saved, "after", TurnPhase::Processing);
    assert_eq!(follower.pushed(), Pushed::Live(LiveTurnState::Running));
}

#[test]
fn a_queued_prompt_never_replaces_the_running_turn_and_a_requeued_claim_is_idle_again() {
    let mut follower = Follower::new();
    let running = follower.running("running");
    let queued = prompt(
        &follower.ledger,
        NAME,
        "queued",
        AgentChatPromptDisposition::Queue,
        1,
    );
    let live = follower.ledger.live_turn(NAME).unwrap().unwrap();
    assert_eq!(live.turn_id, running.message.turn_id);
    follower.settle(&running, DurableTurnPhase::Completed);
    assert_eq!(follower.pushed(), Pushed::Idle);
    let claim = |follower: &Follower| {
        follower
            .ledger
            .claim_agent_chat_prompt_dispatch(OWNER, EPOCH, AgentChatProvider::Codex)
            .unwrap()
            .unwrap()
    };
    for _ in 0..2 {
        assert_eq!(claim(&follower).message, queued.message);
        assert_eq!(follower.pushed(), Pushed::Live(LiveTurnState::Running));
        follower
            .ledger
            .interrupt_agent_chat_prompt_for_storage(&queued.message.message_id, OWNER, EPOCH)
            .unwrap();
        assert_eq!(follower.pushed(), Pushed::Idle);
    }
}

#[test]
fn a_restart_pushes_idle_once_for_each_turn_it_killed_without_reordering_the_list() {
    let mut follower = Follower::new();
    conversation(&follower.ledger, "idle");
    follower.cursor = follower
        .ledger
        .agent_chat_summary_changes(follower.cursor, 10)
        .unwrap()
        .through_cursor;
    let saved = follower.running("killed");
    left_running(&follower.ledger, &saved);
    assert_eq!(
        follower.pushed(),
        Pushed::Live(LiveTurnState::WaitingPermission)
    );
    let updated_at = follower.updated_at();
    std::thread::sleep(std::time::Duration::from_millis(5));
    crash(&follower.ledger);
    assert_eq!(follower.pushed(), Pushed::Idle);
    assert_eq!(follower.updated_at(), updated_at);

    follower.ledger.close_ingress(HostEpoch(2)).unwrap();
    follower.ledger.fence_and_open(HostEpoch(2)).unwrap();
    assert_eq!(follower.pushed(), Pushed::Nothing);
}
