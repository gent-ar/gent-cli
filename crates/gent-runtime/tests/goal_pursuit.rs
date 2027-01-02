mod goal_support;
#[path = "goal_support/usage_limit_resume.rs"]
mod usage_limit_resume;

use gent_core::{
    MAX_CONTINUATIONS_WITHOUT_PROGRESS, MAX_STALLED_CONTINUATIONS, PROVIDER_ANSWER_SECONDS,
};
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatReadLedger, ConversationDelegationLedger, GoalLedger,
    NormalizedSessionBatchLedger,
};
use gent_runtime::GoalControl;
use gent_types::{
    AgentChatPromptDisposition, AgentChatProvider, DurableTurnPhase, GoalConversationActivity,
    GoalStatus, GoalStatusReason, ToolPhase, WorkPhase,
};
use goal_support::{Harness, Refusing, Unreleased};

#[test]
fn a_settled_turn_admits_exactly_one_continuation_carrying_the_goal() {
    let mut harness = Harness::new();
    let goal = harness.set("Ship the release", None, 100);
    let tick = harness.tick(101);
    assert_eq!(tick.admitted.len(), 1);
    let continuation = &tick.admitted[0];
    assert!(harness.tick(102).admitted.is_empty());
    let started = harness.start_next();
    assert_eq!(started.message.message_id, continuation.message_id);
    assert!(started.message.text.contains("\"Ship the release\""));
    assert!(started.message.text.contains(&goal.binding.goal_id));
    assert!(harness.tick(103).admitted.is_empty());
    harness.work(&started, 500);
    harness.settle(&started, DurableTurnPhase::Completed);
    let next = harness.tick(104);
    assert_eq!(next.admitted.len(), 1);
    assert_ne!(next.admitted[0].message_id, started.message.message_id);
    let accounted = harness.current();
    assert_eq!(accounted.tokens_used, 500);
    assert_eq!(accounted.status, GoalStatus::Active);
}

#[test]
fn goal_c1_a_goal_waits_for_the_chat_it_handed_work_to_and_then_continues_once() {
    let mut harness = Harness::new();
    harness.set("Rebuild the film", None, 100);
    assert_eq!(harness.tick(101).admitted.len(), 1);
    let lead = harness.start_next();
    harness.linked_child(&lead);
    let child = harness.start_next();
    assert_ne!(child.message.conversation_id, lead.message.conversation_id);
    harness.settle(&lead, DurableTurnPhase::Completed);
    assert_eq!(harness.tick(102).admitted.len(), 0);
    assert_eq!(harness.tick(103).admitted.len(), 0);
    harness.ask_permission(&child);
    assert_eq!(harness.tick(104).admitted.len(), 0);
    harness.settle(&child, DurableTurnPhase::Completed);
    let next = harness.tick(105);
    assert_eq!(next.admitted.len(), 1);
    assert_eq!(next.admitted[0].conversation_id, harness.conversation);
    assert_eq!(harness.tick(106).admitted.len(), 0);
    harness.start_next();
    assert_eq!(
        harness
            .ledger
            .goal_conversation_activity(&child.message.conversation_id)
            .unwrap(),
        GoalConversationActivity::Quiet
    );
}

#[test]
fn goal_c1_a_goal_waits_for_a_chat_it_messaged_but_two_chats_never_block_each_other() {
    let mut harness = Harness::new();
    harness.set("Rebuild the film", None, 100);
    harness.tick(101);
    let lead = harness.start_next();
    let peer = harness.other_chat();
    harness.message_sent(&lead, &peer);
    harness.settle(&lead, DurableTurnPhase::Completed);
    assert!(harness.tick(102).admitted.is_empty());
    let peer = harness.start_next();
    harness.message_sent(&peer, &lead);
    assert!(harness.tick(103).admitted.is_empty());
    harness.settle(&peer, DurableTurnPhase::Completed);
    assert_eq!(
        harness
            .ledger
            .goal_conversation_activity(&peer.message.conversation_id)
            .unwrap(),
        GoalConversationActivity::Quiet
    );
    assert_eq!(harness.tick(104).admitted.len(), 1);
    assert!(harness.tick(105).admitted.is_empty());
}

#[test]
fn goal_c1_a_chat_that_wakes_its_parent_replaces_the_continuation_instead_of_adding_one() {
    let mut harness = Harness::new();
    harness.set("Rebuild the film", None, 100);
    harness.tick(101);
    let lead = harness.start_next();
    let child = harness.linked_child(&lead);
    harness
        .ledger
        .arm_conversation_wake(&child.message.conversation_id, harness.epoch, 0)
        .unwrap();
    let child = harness.start_next();
    harness.settle(&lead, DurableTurnPhase::Completed);
    harness.settle(&child, DurableTurnPhase::Completed);
    assert!(harness.tick(102).admitted.is_empty());
    let due = harness.ledger.due_conversation_wakes().unwrap();
    assert_eq!(due.len(), 1);
    let wake = harness
        .ledger
        .submit_conversation_wake(&due[0], harness.epoch)
        .unwrap()
        .unwrap();
    assert!(harness.tick(103).admitted.is_empty());
    harness
        .ledger
        .release_agent_chat_prompt_after_readiness(
            &wake.message.message_id,
            &wake.run_id,
            harness.epoch,
        )
        .unwrap();
    let woken = harness.complete(10);
    assert_eq!(woken.message.message_id, wake.message.message_id);
    assert_eq!(harness.tick(104).admitted.len(), 1);
}

fn waiting_for_commands(commands: &[&str]) -> (Harness, gent_types::AgentChatPromptSaved) {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let launch = harness.start_next();
    for command in commands {
        harness.tool(&launch, command, ToolPhase::Started);
        harness.tool(&launch, command, ToolPhase::Background);
    }
    harness.settle(&launch, DurableTurnPhase::Completed);
    assert_eq!(harness.tick(102).admitted.len(), 1);
    harness.complete(10);
    assert!(harness.tick(103).admitted.is_empty());
    assert!(harness.tick(104).admitted.is_empty());
    (harness, launch)
}

#[test]
fn goal_c1_a_waiting_goal_continues_once_for_each_command_that_ends() {
    let (mut harness, launch) = waiting_for_commands(&["build", "server"]);
    let counted = harness.current().turns_without_progress;
    harness.tool(&launch, "build", ToolPhase::Interrupted);
    assert_eq!(harness.tick(105).admitted.len(), 1);
    harness.complete(10);
    assert!(harness.tick(106).admitted.is_empty());
    assert_eq!(harness.current().turns_without_progress, counted);
    harness.tool(&launch, "server", ToolPhase::Completed);
    assert_eq!(harness.tick(107).admitted.len(), 1);
}

#[test]
fn goal_c1_a_running_server_never_holds_back_a_goal_that_works() {
    let (mut harness, _) = waiting_for_commands(&["server"]);
    let user = harness.user_prompt(AgentChatPromptDisposition::Send);
    harness.start_next();
    harness.settle(&user, DurableTurnPhase::Completed);
    for now in 105..108 {
        assert_eq!(harness.tick(now).admitted.len(), 1);
        let working = harness.start_next();
        harness.tool(&working, &format!("edit-{now}"), ToolPhase::Started);
        harness.tool(&working, &format!("edit-{now}"), ToolPhase::Completed);
        harness.settle(&working, DurableTurnPhase::Completed);
    }
}

#[test]
fn the_summary_tells_a_goal_that_waits_for_a_command_from_one_about_to_continue() {
    let goal = |harness: &Harness| {
        harness
            .ledger
            .read_agent_chat_summary(&harness.conversation.0)
            .unwrap()
            .goal
            .unwrap()
    };
    let summaries = |harness: &Harness| {
        harness
            .ledger
            .agent_chat_summary_changes(0, 100)
            .unwrap()
            .through_cursor
    };
    let (mut harness, launch) = waiting_for_commands(&["server"]);
    assert_eq!(goal(&harness).status, GoalStatus::Active);
    assert!(goal(&harness).waits_for_command);
    let before = summaries(&harness);
    harness.tool(&launch, "server", ToolPhase::Completed);
    assert!(summaries(&harness) > before);
    assert!(!goal(&harness).waits_for_command);
    assert_eq!(harness.tick(105).admitted.len(), 1);
    assert!(!goal(&harness).waits_for_command);
    harness.complete(10);
    assert_eq!(goal(&harness).status, GoalStatus::Active);
    assert!(!goal(&harness).waits_for_command);
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn waits(harness: &Harness, now: u64) -> bool {
    let tick = harness.tick(now);
    assert_eq!(tick.recheck_after.is_some(), tick.admitted.is_empty());
    tick.recheck_after.is_some()
}

#[test]
fn goal_c1_the_turn_a_provider_takes_for_an_ended_command_is_its_continuation() {
    let (mut harness, launch) = waiting_for_commands(&["build", "server"]);
    harness.tool(&launch, "build", ToolPhase::Completed);
    let ended = unix_seconds();
    assert!(waits(&harness, ended));
    harness.provider_turn(&launch);
    let tick = harness.tick(ended + 60);
    assert!(tick.admitted.is_empty() && tick.recheck_after.is_none());
    harness.tool(&launch, "server", ToolPhase::Completed);
    let ended = unix_seconds();
    assert!(waits(&harness, ended));
    harness.provider_turn(&launch);
    assert_eq!(harness.tick(ended).admitted.len(), 1);
}

fn running_sub_agents(harness: &Harness) -> u32 {
    harness
        .ledger
        .read_agent_chat_summary(&harness.conversation.0)
        .unwrap()
        .background_work
        .map_or(0, |work| work.sub_agents)
}

#[test]
fn goal_c1_a_sub_agent_that_outlives_its_parent_turn_holds_the_goal_until_it_ends() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let launch = harness.start_next();
    harness.child(&launch, "helper", None);
    harness.settle(&launch, DurableTurnPhase::Completed);
    assert_eq!(running_sub_agents(&harness), 1);
    for now in [102, 103] {
        assert!(harness.tick(now).admitted.is_empty());
    }

    harness.child(&launch, "helper", Some(WorkPhase::Done));

    assert_eq!(running_sub_agents(&harness), 0);
    let late = unix_seconds() + PROVIDER_ANSWER_SECONDS;
    assert_eq!(harness.tick(late).admitted.len(), 1);
}

#[test]
fn goal_c1_a_background_agent_that_has_called_no_tool_yet_holds_the_goal_as_a_sub_agent() {
    for name in ["Agent", "Task"] {
        let mut harness = Harness::new();
        harness.set("Ship", None, 100);
        harness.tick(101);
        let launch = harness.start_next();
        harness.named_tool(&launch, "agent-helper", name, ToolPhase::Background);
        harness.settle(&launch, DurableTurnPhase::Completed);
        assert_eq!(running_sub_agents(&harness), 1, "{name}");
        assert!(harness.tick(102).admitted.is_empty(), "{name}");

        harness.child(&launch, "helper", None);
        assert_eq!(running_sub_agents(&harness), 1, "{name}");
        harness.child(&launch, "helper", Some(WorkPhase::Done));
        harness.named_tool(&launch, "agent-helper", name, ToolPhase::Completed);

        assert_eq!(running_sub_agents(&harness), 0, "{name}");
        let late = unix_seconds() + PROVIDER_ANSWER_SECONDS;
        assert_eq!(harness.tick(late).admitted.len(), 1, "{name}");
    }
}

#[test]
fn goal_c1_an_end_the_provider_never_answers_continues_the_goal_once_when_the_hold_ends() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let launch = harness.start_next();
    harness.child(&launch, "stopped", None);
    harness.tool(&launch, "build", ToolPhase::Background);
    harness.settle(&launch, DurableTurnPhase::Completed);
    assert!(harness.tick(102).admitted.is_empty());
    harness.child(&launch, "stopped", Some(WorkPhase::Interrupted));
    assert!(waits(&harness, unix_seconds()));
    harness.tool(&launch, "build", ToolPhase::Completed);
    let ended = unix_seconds();
    assert!(waits(&harness, ended));
    assert!(waits(&harness, ended + PROVIDER_ANSWER_SECONDS - 2));
    let late = ended + PROVIDER_ANSWER_SECONDS;
    assert_eq!(harness.tick(late).admitted.len(), 1);
    assert!(harness.tick(late + 1).admitted.is_empty());
    let turn = harness
        .ledger
        .start_provider_turn(&harness.conversation.0, &launch.run_id.0, harness.epoch)
        .unwrap();
    assert!(harness.tick(late + 2).admitted.is_empty());
    harness
        .ledger
        .settle_provider_turn(&turn, harness.epoch, DurableTurnPhase::Completed)
        .unwrap();
    assert!(harness.tick(late + 3).admitted.is_empty());
    harness.complete(10);
    assert_eq!(harness.tick(late + 4).admitted.len(), 1);
}

#[test]
fn goal_c1_a_user_prompt_or_a_restart_during_the_hold_is_followed_by_one_continuation() {
    for restart in [false, true] {
        let (mut harness, launch) = waiting_for_commands(&["build"]);
        harness.tool(&launch, "build", ToolPhase::Completed);
        let ended = unix_seconds();
        assert!(waits(&harness, ended));
        if restart {
            harness.restart();
        } else {
            harness.user_prompt(AgentChatPromptDisposition::Send);
            assert!(harness.tick(ended).admitted.is_empty());
            harness.complete(10);
        }
        assert_eq!(harness.tick(ended).admitted.len(), 1);
        assert!(
            harness
                .tick(ended + PROVIDER_ANSWER_SECONDS)
                .admitted
                .is_empty()
        );
    }
}

#[test]
fn goal_c1_a_resume_or_a_restart_ends_the_wait_for_a_command() {
    let (mut harness, _) = waiting_for_commands(&["build"]);
    let mut goal = harness.current();
    for control in [GoalControl::Pause, GoalControl::Resume] {
        let gent_runtime::GoalResult::Goal(Some(next)) = harness
            .goals
            .control(
                &harness.conversation,
                &goal.binding.goal_id,
                goal.revision,
                control,
                harness.epoch,
                105,
            )
            .unwrap()
        else {
            panic!("the user controls the goal");
        };
        goal = next;
    }
    assert_eq!(harness.tick(106).admitted.len(), 1);
    harness.complete(10);
    assert!(harness.tick(107).admitted.is_empty());
    harness.restart();
    assert_eq!(harness.tick(108).admitted.len(), 1);
    assert!(harness.tick(109).admitted.is_empty());
}

#[test]
fn a_waiting_user_prompt_runs_before_the_next_continuation() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let continuation = harness.start_next();
    let user = harness.user_prompt(AgentChatPromptDisposition::Queue);
    harness.settle(&continuation, DurableTurnPhase::Completed);
    assert!(harness.tick(102).admitted.is_empty());
    let started = harness.start_next();
    assert_eq!(started.message.message_id, user.message.message_id);
    assert!(harness.tick(103).admitted.is_empty());
    harness.settle(&started, DurableTurnPhase::Completed);
    assert_eq!(harness.tick(104).admitted.len(), 1);
}

#[test]
fn pause_leaves_the_running_turn_and_resume_schedules_one_continuation() {
    let harness = Harness::new();
    let goal = harness.set("Ship", None, 100);
    harness.tick(101);
    let running = harness.start_next();
    let paused = harness.goals.control(
        &harness.conversation,
        &goal.binding.goal_id,
        goal.revision,
        GoalControl::Pause,
        harness.epoch,
        110,
    );
    assert!(
        matches!(paused, Ok(gent_runtime::GoalResult::Goal(Some(ref paused))) if paused.status == GoalStatus::Paused)
    );
    harness.settle(&running, DurableTurnPhase::Completed);
    assert!(harness.tick(120).admitted.is_empty());
    let current = harness.current();
    assert_eq!(current.time_used_seconds, 10);
    harness
        .goals
        .control(
            &harness.conversation,
            &goal.binding.goal_id,
            current.revision,
            GoalControl::Resume,
            harness.epoch,
            500,
        )
        .unwrap();
    assert_eq!(harness.tick(501).admitted.len(), 1);
    assert!(harness.tick(502).admitted.is_empty());
    assert_eq!(harness.current().time_used_at(530), 40);
}

#[test]
fn a_steer_inside_a_pursuit_turn_keeps_the_goal_but_a_user_stop_pauses_it() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let running = harness.start_next();
    harness.user_prompt(AgentChatPromptDisposition::Queue);
    harness.settle(&running, DurableTurnPhase::Interrupted);
    assert!(harness.tick(102).admitted.is_empty());
    assert_eq!(harness.current().status, GoalStatus::Active);
    let steered = harness.start_next();
    harness.settle(&steered, DurableTurnPhase::Completed);
    assert_eq!(harness.tick(103).admitted.len(), 1);
    let continuation = harness.start_next();
    let stopped = harness
        .goals
        .stop(&harness.conversation, harness.epoch, 110)
        .unwrap()
        .expect("a user stop pauses the goal");
    assert_eq!(
        (stopped.status, stopped.reason),
        (GoalStatus::Paused, GoalStatusReason::UserStopped)
    );
    harness.settle(&continuation, DurableTurnPhase::Interrupted);
    assert!(harness.tick(111).admitted.is_empty());
    assert_eq!(
        harness
            .goals
            .stop(&harness.conversation, harness.epoch, 112)
            .unwrap(),
        None
    );
}

#[test]
fn the_model_completion_report_is_accepted_only_during_a_pursuit_turn() {
    let mut harness = Harness::new();
    let goal = harness.set("Ship", None, 100);
    let report = |harness: &Harness, now| {
        harness
            .goals
            .report(
                &goal.binding.goal_id,
                gent_types::GoalReportOutcome::Complete,
                Some("Released".into()),
                harness.epoch,
                now,
            )
            .unwrap()
    };
    assert_eq!(
        report(&harness, 101),
        gent_runtime::GoalResult::Rejected(gent_core::GoalRejection::NoActiveTurn)
    );
    harness.tick(102);
    let running = harness.start_next();
    let gent_runtime::GoalResult::Goal(Some(complete)) = report(&harness, 103) else {
        panic!("in-flight report must settle the goal");
    };
    assert_eq!(
        (complete.status, complete.reason),
        (GoalStatus::Complete, GoalStatusReason::ModelCompleted)
    );
    harness.work(&running, 10);
    harness.settle(&running, DurableTurnPhase::Completed);
    assert!(harness.tick(104).admitted.is_empty());
    assert_eq!(harness.current().status, GoalStatus::Complete);
    let clear = |harness: &Harness, revision| {
        harness
            .goals
            .control(
                &harness.conversation,
                &goal.binding.goal_id,
                revision,
                GoalControl::Clear,
                harness.epoch,
                105,
            )
            .unwrap()
    };
    let gent_runtime::GoalResult::Goal(Some(dismissed)) = clear(&harness, complete.revision) else {
        panic!("a completed goal must be clearable");
    };
    assert_eq!(
        (dismissed.status, dismissed.reason, dismissed.revision),
        (
            GoalStatus::Cleared,
            GoalStatusReason::UserCleared,
            complete.revision + 1
        )
    );
    assert_eq!(
        harness.goals.current(&harness.conversation).unwrap(),
        gent_runtime::GoalResult::Goal(None)
    );
    assert_eq!(
        clear(&harness, dismissed.revision),
        gent_runtime::GoalResult::Rejected(gent_core::GoalRejection::NotActive)
    );
}

#[test]
fn provider_failure_and_refused_admission_block_without_spinning() {
    let harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let failed = harness.start_next();
    harness.settle(&failed, DurableTurnPhase::Failed);
    let tick = harness.tick(102);
    assert!(tick.admitted.is_empty());
    assert_eq!(harness.current().reason, GoalStatusReason::ProviderFailed);
    assert!(harness.tick(103).admitted.is_empty());

    let refused = Harness::new();
    refused.set("Ship", None, 100);
    let tick = refused
        .pursuit
        .tick(refused.epoch, 101, &mut Refusing, |_| Ok(Some(())))
        .unwrap();
    assert_eq!(tick.settled[0].reason, GoalStatusReason::AdmissionHeld);
    assert!(
        refused
            .pursuit
            .tick(refused.epoch, 102, &mut Refusing, |_| Ok(Some(())))
            .unwrap()
            .settled
            .is_empty()
    );
}

#[test]
fn the_token_budget_and_the_progress_ceiling_stop_pursuit() {
    let mut budget = Harness::new();
    budget.set("Ship", Some(1_000), 100);
    budget.tick(101);
    budget.complete(1_200);
    let tick = budget.tick(102);
    assert!(tick.admitted.is_empty());
    assert_eq!(budget.current().status, GoalStatus::BudgetLimited);

    for (calls_tools, ceiling) in [
        (true, MAX_CONTINUATIONS_WITHOUT_PROGRESS),
        (false, MAX_STALLED_CONTINUATIONS),
    ] {
        let mut idle = Harness::new();
        idle.set("Ship", None, 100);
        for now in 0..u64::from(ceiling) {
            assert_eq!(idle.tick(101 + now).admitted.len(), 1);
            let saved = idle.start_next();
            if calls_tools {
                idle.tool(&saved, &format!("read-{now}"), ToolPhase::Started);
                idle.tool(&saved, &format!("read-{now}"), ToolPhase::Completed);
            }
            idle.work(&saved, 10);
            idle.settle(&saved, DurableTurnPhase::Completed);
        }
        assert!(idle.tick(200).admitted.is_empty());
        let blocked = idle.current();
        assert_eq!(
            (blocked.status, blocked.reason),
            (GoalStatus::Paused, GoalStatusReason::NoProgressLimit)
        );
    }
}

#[test]
fn goal_c4_a_restart_pauses_a_cut_short_turn_but_rewakes_an_unstarted_continuation() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    harness.start_next();
    harness.restart();
    assert!(harness.tick(200).admitted.is_empty());
    assert!(harness.tick(201).admitted.is_empty());
    let paused = harness.current();
    assert_eq!(
        (paused.status, paused.reason),
        (GoalStatus::Paused, GoalStatusReason::TurnInterrupted)
    );
    assert!(
        harness
            .ledger
            .goal_turns(&harness.conversation.0, 0)
            .unwrap()
            .iter()
            .all(|turn| turn.phase.is_terminal())
    );

    let mut unwoken = Harness::new();
    unwoken.set("Ship", None, 100);
    unwoken
        .pursuit
        .tick(unwoken.epoch, 101, &mut Unreleased, |_| Ok(Some(())))
        .unwrap();
    unwoken.restart();
    assert_eq!(unwoken.tick(200).admitted.len(), 1);
    assert!(unwoken.tick(201).admitted.is_empty());
    assert_eq!(
        unwoken
            .ledger
            .goal_turns(&unwoken.conversation.0, 0)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn the_goal_survives_provider_switches_and_continues_on_the_selected_run() {
    let mut harness = Harness::new();
    let goal = harness.set("Ship across providers", None, 100);
    harness.tick(101);
    let claude = harness.start_next();
    harness.tool(&claude, "read", ToolPhase::Completed);
    harness.work(&claude, 100);
    harness.settle(&claude, DurableTurnPhase::Completed);
    let codex_run = harness.switch(AgentChatProvider::Codex, "gpt-5.6");
    let tick = harness.tick(102);
    assert_eq!(tick.admitted.len(), 1);
    assert_eq!(tick.admitted[0].run_id, codex_run);
    assert!(
        harness
            .ledger
            .claim_agent_chat_prompt_dispatch(
                "provider-host",
                harness.epoch,
                AgentChatProvider::Claude
            )
            .unwrap()
            .is_none()
    );
    let codex = harness.start_next_for(AgentChatProvider::Codex);
    assert!(codex.message.text.contains(&goal.binding.goal_id));
    harness.tool(&codex, "edit", ToolPhase::Completed);
    harness.work(&codex, 200);
    harness.settle(&codex, DurableTurnPhase::Completed);
    let claurst_run = harness.switch(AgentChatProvider::Claurst, "qwen3-4b");
    let tick = harness.tick(103);
    assert_eq!(tick.admitted[0].run_id, claurst_run);
    let claurst = harness.start_next_for(AgentChatProvider::Claurst);
    assert_eq!(claurst.run_id, claurst_run);
    let current = harness.current();
    assert_eq!(current.binding, goal.binding);
    assert_eq!(
        (current.status, current.tokens_used),
        (GoalStatus::Active, 300)
    );
}

fn reported(harness: &Harness, outcome: gent_types::GoalReportOutcome, now: u64) -> GoalStatus {
    let goal_id = harness.current().binding.goal_id;
    let result = harness
        .goals
        .report(&goal_id, outcome, None, harness.epoch, now)
        .unwrap();
    let gent_runtime::GoalResult::Goal(Some(goal)) = result else {
        panic!("the report must be accepted");
    };
    goal.status
}

#[test]
fn goal_f1_a_follow_up_sets_a_blocked_goal_aside_and_the_agent_resumes_it_in_that_turn() {
    use gent_types::GoalReportOutcome::{Blocked, Resumed};
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let running = harness.start_next();
    assert_eq!(reported(&harness, Blocked, 102), GoalStatus::Blocked);
    harness.settle(&running, DurableTurnPhase::Completed);
    let user = harness.user_prompt(AgentChatPromptDisposition::Send);
    assert_eq!(harness.current().status, GoalStatus::SetAside);
    let started = harness.start_next();
    assert_eq!(started.message.message_id, user.message.message_id);
    assert!(harness.tick(103).admitted.is_empty());
    assert_eq!(reported(&harness, Resumed, 104), GoalStatus::Active);
    assert!(harness.tick(105).admitted.is_empty());
    harness.settle(&started, DurableTurnPhase::Completed);
    assert_eq!(harness.tick(106).admitted.len(), 1);
}

#[test]
fn goal_f1_a_goal_the_agent_leaves_aside_stays_quiet_and_can_still_be_completed_later() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness
        .goals
        .stop(&harness.conversation, harness.epoch, 101)
        .unwrap();
    for now in [102, 103] {
        harness.user_prompt(AgentChatPromptDisposition::Send);
        harness.complete(10);
        assert!(harness.tick(now).admitted.is_empty());
        assert_eq!(harness.current().status, GoalStatus::SetAside);
    }
    harness.user_prompt(AgentChatPromptDisposition::Send);
    harness.start_next();
    assert_eq!(
        reported(&harness, gent_types::GoalReportOutcome::Complete, 104),
        GoalStatus::Complete
    );
}

#[test]
fn goal_f4_a_prompt_queued_before_the_goal_settled_follows_it_up_when_it_starts() {
    use gent_types::GoalReportOutcome::{Blocked, Complete};
    for (outcome, settled) in [
        (Blocked, GoalStatus::Blocked),
        (Complete, GoalStatus::Complete),
    ] {
        let mut harness = Harness::new();
        harness.set("Ship", None, 100);
        harness.tick(101);
        let running = harness.start_next();
        harness.user_prompt(AgentChatPromptDisposition::Queue);
        assert_eq!(reported(&harness, outcome, 102), settled);
        harness.settle(&running, DurableTurnPhase::Completed);
        assert_eq!(harness.current().status, settled);
        harness.start_next();
        match harness.goals.current(&harness.conversation).unwrap() {
            gent_runtime::GoalResult::Goal(None) => assert_eq!(settled, GoalStatus::Complete),
            gent_runtime::GoalResult::Goal(Some(goal)) => {
                assert_eq!(
                    (settled, goal.status),
                    (GoalStatus::Blocked, GoalStatus::SetAside)
                );
            }
            other => panic!("unexpected goal result {other:?}"),
        }
    }
}

#[test]
fn goal_f3_only_a_users_prompt_carries_the_goal_and_never_one_the_user_paused() {
    let mut harness = Harness::new();
    let goal = harness.set("Ship", None, 100);
    harness.tick(101);
    let continuation = harness.start_next();
    let beside = |harness: &Harness, saved: &gent_types::AgentChatPromptSaved| {
        gent_ports::AgentChatPromptDispatchLedger::goal_beside_user_prompt(
            &harness.ledger,
            &saved.message.message_id,
        )
        .unwrap()
        .map(|goal| goal.status)
    };
    assert_eq!(beside(&harness, &continuation), None);
    let user = harness.user_prompt(AgentChatPromptDisposition::Queue);
    assert_eq!(beside(&harness, &user), Some(GoalStatus::Active));
    harness
        .goals
        .control(
            &harness.conversation,
            &goal.binding.goal_id,
            harness.current().revision,
            GoalControl::Pause,
            harness.epoch,
            110,
        )
        .unwrap();
    assert_eq!(beside(&harness, &user), None);
}

#[test]
fn goal_f6_every_prompt_after_a_finished_goal_says_so_until_the_next_goal() {
    let mut harness = Harness::new();
    harness.set("Ship", None, 100);
    harness.tick(101);
    let running = harness.start_next();
    reported(&harness, gent_types::GoalReportOutcome::Complete, 102);
    harness.settle(&running, DurableTurnPhase::Completed);
    for _ in 0..2 {
        let prompt = harness.user_prompt(AgentChatPromptDisposition::Send);
        harness.complete(10);
        let goal = gent_ports::AgentChatPromptDispatchLedger::goal_beside_user_prompt(
            &harness.ledger,
            &prompt.message.message_id,
        )
        .unwrap()
        .unwrap();
        assert_eq!(goal.status, GoalStatus::Cleared);
    }
    harness
        .goals
        .set(
            "next-goal",
            &harness.conversation,
            "Import".into(),
            None,
            harness.epoch,
            110,
        )
        .unwrap();
    assert_eq!(harness.current().status, GoalStatus::Active);
}
