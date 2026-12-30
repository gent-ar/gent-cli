use gent_runtime::{
    AgentChatConversationAuthority, AgentChatConversationRequest, AgentChatConversationResult,
    AgentChatConversationService, GoalAuthority, GoalContinuationAdmission, GoalContinuationWake,
    GoalPursuitService, GoalResult, GoalService,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId, AgentChatSelection,
    HostEpoch, ReceiptId, WorkspaceRecord,
};

use crate::workspace_git_gate::occupancy;

const EPOCH: HostEpoch = HostEpoch(1);

struct Accepting;

impl GoalContinuationAdmission for Accepting {
    fn admit(&mut self, _: &GoalContinuationWake) -> Result<(), String> {
        Ok(())
    }
}

struct Goals {
    _data: tempfile::TempDir,
    folders: tempfile::TempDir,
    ledger: SqliteLedger,
    pursuit: GoalPursuitService<SqliteLedger>,
    held: String,
    elsewhere: String,
}

impl Goals {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let ledger = SqliteLedger::open(data.path().join("gent.db")).unwrap();
        let mut goals = Self {
            pursuit: GoalPursuitService::new(ledger.clone()),
            folders: tempfile::tempdir().unwrap(),
            ledger,
            _data: data,
            held: String::new(),
            elsewhere: String::new(),
        };
        goals.held = goals.start("held");
        goals.elsewhere = goals.start("elsewhere");
        goals
    }

    fn folder(&self, name: &str) -> String {
        self.folders.path().join(name).display().to_string()
    }

    fn start(&self, name: &str) -> String {
        std::fs::create_dir_all(self.folders.path().join(name)).unwrap();
        let created = AgentChatConversationService::new(
            self.ledger.clone(),
            AgentChatConversationAuthority::Approved,
        )
        .create(&AgentChatConversationRequest {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId(format!("create-{name}")),
            receipt_id: ReceiptId(format!("create-{name}")),
            host_epoch: EPOCH,
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "haiku".into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Agent,
            },
            workspace: WorkspaceRecord {
                workspace_id: format!("workspace-{name}"),
                canonical_path: self.folder(name),
            },
        })
        .unwrap();
        let AgentChatConversationResult::Created(created) = created else {
            panic!("approved setup creates a conversation");
        };
        let goal = GoalService::new(self.ledger.clone(), GoalAuthority::Approved)
            .set(
                &format!("goal-{name}"),
                &created.conversation_id,
                format!("finish {name}"),
                None,
                EPOCH,
                100,
            )
            .unwrap();
        assert!(matches!(goal, GoalResult::Goal(Some(_))));
        created.conversation_id.0
    }

    fn tick(&self, now: u64) -> Vec<String> {
        let mut started = self
            .pursuit
            .tick(EPOCH, now, &mut Accepting, |conversation_id| {
                occupancy::try_admit_conversation(&self.ledger, conversation_id)
            })
            .unwrap()
            .admitted
            .into_iter()
            .map(|wake| wake.conversation_id.0)
            .collect::<Vec<_>>();
        started.sort();
        started
    }
}

fn held_folder_waits_and_others_run(hold: fn(&str) -> occupancy::Exclusion) {
    let goals = Goals::new();
    let exclusion = hold(&goals.folder("held"));
    assert_eq!(goals.tick(101), std::slice::from_ref(&goals.elsewhere));
    assert!(goals.tick(102).is_empty());
    drop(exclusion);
    assert_eq!(goals.tick(103), std::slice::from_ref(&goals.held));
}

#[test]
fn no_goal_turn_starts_while_its_folder_is_being_restored_and_it_starts_after() {
    held_folder_waits_and_others_run(occupancy::restore);
}

#[test]
fn no_goal_turn_starts_while_its_worktree_is_being_removed_and_it_starts_after() {
    held_folder_waits_and_others_run(occupancy::remove);
}

struct Refusing;

impl GoalContinuationAdmission for Refusing {
    fn admit(&mut self, _: &GoalContinuationWake) -> Result<(), String> {
        Err("no provider".into())
    }
}

fn commits_of_each_tick(goals: &Goals, admission: &mut dyn GoalContinuationAdmission) -> Vec<u64> {
    (0..5)
        .map(|tick| {
            let before = goals.ledger.commit_count();
            goals
                .pursuit
                .tick(EPOCH, 101 + tick, admission, |conversation_id| {
                    occupancy::try_admit_conversation(&goals.ledger, conversation_id)
                })
                .unwrap();
            goals.ledger.commit_count() - before
        })
        .collect()
}

#[test]
fn a_goal_tick_does_not_wake_itself_after_it_has_started_the_goals() {
    let commits = commits_of_each_tick(&Goals::new(), &mut Accepting);
    assert!(commits[0] > 0);
    assert_eq!(commits[1..], [0, 0, 0, 0]);
}

#[test]
fn a_goal_that_cannot_start_does_not_wake_itself_again() {
    let commits = commits_of_each_tick(&Goals::new(), &mut Refusing);
    assert!(commits[0] > 0);
    assert_eq!(commits[1..], [0, 0, 0, 0]);
}

#[test]
fn a_goal_waiting_for_its_folder_asks_to_be_checked_again_without_writing() {
    let goals = Goals::new();
    goals.tick(101);
    let _exclusion = occupancy::restore(&goals.folder("held"));
    let before = goals.ledger.commit_count();
    let tick = goals
        .pursuit
        .tick(EPOCH, 102, &mut Accepting, |conversation_id| {
            occupancy::try_admit_conversation(&goals.ledger, conversation_id)
        })
        .unwrap();
    assert!(tick.workspace_held);
    assert_eq!(goals.ledger.commit_count(), before);
}
