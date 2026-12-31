use gent_types::{
    DurableTurnPhase, GoalConversationActivity, GoalDispatchState, GoalStatus, GoalStatusReason,
    GoalTurnObservation, ProviderFailureClassification,
};

use crate::goal_tests::active;
use crate::{
    GoalPursuitStep, GoalUserCommand, MAX_CONTINUATIONS_WITHOUT_PROGRESS,
    MAX_STALLED_CONTINUATIONS, accounted_goal, apply_user_command, next_pursuit_step,
};

fn turn(ordinal: u64, phase: DurableTurnPhase) -> GoalTurnObservation {
    GoalTurnObservation {
        ordinal,
        message_id: format!("message-{ordinal}"),
        run_id: "run-1".into(),
        receipt_id: format!("receipt-{ordinal}"),
        turn_id: format!("turn-{ordinal}"),
        phase,
        dispatch: if phase.is_terminal() {
            GoalDispatchState::Settled
        } else {
            GoalDispatchState::InFlight
        },
        continuation_of: None,
        held: false,
        withdrawn: false,
        tokens: 0,
        called_tool: false,
        failure: None,
    }
}

fn continuation(ordinal: u64, phase: DurableTurnPhase) -> GoalTurnObservation {
    GoalTurnObservation {
        continuation_of: Some("goal-1".into()),
        ..turn(ordinal, phase)
    }
}

fn working(ordinal: u64) -> GoalTurnObservation {
    GoalTurnObservation {
        called_tool: true,
        ..continuation(ordinal, DurableTurnPhase::Completed)
    }
}

fn admitted_before_block(
    mut goal: gent_types::GoalRecord,
    answer: impl Fn(u64) -> GoalTurnObservation,
) -> u64 {
    let mut admitted = 0;
    for ordinal in 3.. {
        if next_pursuit_step(&goal, &[], GoalConversationActivity::Quiet, 110)
            != GoalPursuitStep::Admit
        {
            break;
        }
        admitted += 1;
        goal = accounted_goal(
            &goal,
            &[answer(ordinal)],
            GoalConversationActivity::Quiet,
            110,
        );
    }
    let GoalPursuitStep::Settle(blocked) =
        next_pursuit_step(&goal, &[], GoalConversationActivity::Quiet, 120)
    else {
        panic!("pursuit must end by blocking the goal");
    };
    assert_eq!(
        (blocked.status, blocked.reason),
        (GoalStatus::Blocked, GoalStatusReason::NoProgressLimit)
    );
    admitted
}

#[test]
fn goal_c9_continuations_answered_without_a_tool_block_the_goal_after_two() {
    assert_eq!(
        admitted_before_block(active(100), |ordinal| continuation(
            ordinal,
            DurableTurnPhase::Completed
        )),
        u64::from(MAX_STALLED_CONTINUATIONS)
    );
    assert_eq!(
        admitted_before_block(active(100), working),
        u64::from(MAX_CONTINUATIONS_WITHOUT_PROGRESS)
    );
    assert_eq!(
        admitted_before_block(active(100), |ordinal| if ordinal == 3 {
            continuation(ordinal, DurableTurnPhase::Completed)
        } else {
            working(ordinal)
        }),
        u64::from(MAX_CONTINUATIONS_WITHOUT_PROGRESS / MAX_STALLED_CONTINUATIONS + 1)
    );
    let stalled = accounted_goal(
        &active(100),
        &[continuation(3, DurableTurnPhase::Completed)],
        GoalConversationActivity::Quiet,
        110,
    );
    let twice = accounted_goal(
        &stalled,
        &[continuation(4, DurableTurnPhase::Completed)],
        GoalConversationActivity::Quiet,
        111,
    );
    let GoalPursuitStep::Settle(blocked) =
        next_pursuit_step(&twice, &[], GoalConversationActivity::Quiet, 112)
    else {
        panic!("a second stalled continuation must block the goal");
    };
    let resumed = apply_user_command(
        &blocked,
        blocked.revision,
        GoalUserCommand::Resume {
            accounted_through_ordinal: blocked.accounted_through_ordinal,
        },
        113,
    )
    .unwrap();
    assert_eq!(resumed.turns_without_progress, 0);
    assert_eq!(
        admitted_before_block(resumed, |ordinal| continuation(
            ordinal + 10,
            DurableTurnPhase::Completed
        )),
        u64::from(MAX_STALLED_CONTINUATIONS)
    );
    for activity in [
        GoalConversationActivity::Working,
        GoalConversationActivity::AwaitingAnswer {
            ended_at_unix_seconds: 105,
        },
    ] {
        let waited = accounted_goal(
            &stalled,
            &[continuation(4, DurableTurnPhase::Completed)],
            activity,
            110,
        );
        assert_eq!(
            waited.turns_without_progress,
            stalled.turns_without_progress + 1
        );
    }
}

#[test]
fn accounting_adds_tokens_and_advances_through_the_terminal_prefix() {
    let goal = active(100);
    let turns = [
        GoalTurnObservation {
            tokens: 40,
            ..continuation(3, DurableTurnPhase::Completed)
        },
        turn(4, DurableTurnPhase::Active),
        GoalTurnObservation {
            tokens: 900,
            ..turn(5, DurableTurnPhase::Completed)
        },
    ];
    let next = accounted_goal(&goal, &turns, GoalConversationActivity::Quiet, 120);
    assert_eq!(next.accounted_through_ordinal, 3);
    assert_eq!(next.tokens_used, 40);
    assert_eq!(next.revision, 2);
    assert_eq!(
        accounted_goal(&next, &turns, GoalConversationActivity::Quiet, 130),
        next
    );
}

#[test]
fn goal_c6_every_unattended_continuation_turn_counts_toward_the_ceiling() {
    let mut goal = active(100);
    for ordinal in 3..3 + u64::from(MAX_CONTINUATIONS_WITHOUT_PROGRESS) {
        goal = accounted_goal(
            &goal,
            &[working(ordinal)],
            GoalConversationActivity::Quiet,
            110,
        );
        if goal.turns_without_progress < MAX_CONTINUATIONS_WITHOUT_PROGRESS {
            assert_eq!(
                next_pursuit_step(&goal, &[], GoalConversationActivity::Quiet, 111),
                GoalPursuitStep::Admit
            );
        }
    }
    let GoalPursuitStep::Settle(blocked) =
        next_pursuit_step(&goal, &[], GoalConversationActivity::Quiet, 120)
    else {
        panic!("a goal past its progress ceiling must settle");
    };
    assert_eq!(blocked.status, GoalStatus::Blocked);
    assert_eq!(blocked.reason, GoalStatusReason::NoProgressLimit);
    let next_ordinal = 3 + u64::from(MAX_CONTINUATIONS_WITHOUT_PROGRESS);
    let user_turn = accounted_goal(
        &goal,
        &[turn(next_ordinal, DurableTurnPhase::Completed)],
        GoalConversationActivity::Quiet,
        130,
    );
    assert_eq!(user_turn.turns_without_progress, 0);
}

#[test]
fn provider_failures_settle_with_typed_reasons_and_restart_loss_pauses() {
    let goal = active(100);
    let cases = [
        (
            Some(ProviderFailureClassification::Authentication),
            GoalStatus::Blocked,
            GoalStatusReason::ProviderAuthentication,
        ),
        (
            Some(ProviderFailureClassification::RateLimited),
            GoalStatus::UsageLimited,
            GoalStatusReason::ProviderUsageLimit,
        ),
        (None, GoalStatus::Blocked, GoalStatusReason::ProviderFailed),
    ];
    for (failure, status, reason) in cases {
        let failed = GoalTurnObservation {
            failure,
            ..continuation(3, DurableTurnPhase::Failed)
        };
        let next = accounted_goal(&goal, &[failed], GoalConversationActivity::Quiet, 150);
        assert_eq!((next.status, next.reason), (status, reason));
        assert_eq!((next.time_used_seconds, next.active_since), (50, None));
        assert_eq!(
            next_pursuit_step(&next, &[], GoalConversationActivity::Quiet, 151),
            GoalPursuitStep::Idle
        );
    }
    let unprovable = GoalTurnObservation {
        dispatch: GoalDispatchState::Unprovable,
        ..continuation(3, DurableTurnPhase::Failed)
    };
    let lost = accounted_goal(&goal, &[unprovable], GoalConversationActivity::Quiet, 150);
    assert_eq!(
        (lost.status, lost.reason),
        (GoalStatus::Paused, GoalStatusReason::TurnInterrupted)
    );
    assert_eq!(
        next_pursuit_step(&lost, &[], GoalConversationActivity::Quiet, 151),
        GoalPursuitStep::Idle
    );
}

#[test]
fn goal_c4_a_latest_turn_that_did_not_finish_on_its_own_pauses_the_goal() {
    for phase in [DurableTurnPhase::Interrupted, DurableTurnPhase::Cancelled] {
        for ended in [continuation(3, phase), turn(3, phase)] {
            let next = accounted_goal(&active(100), &[ended], GoalConversationActivity::Quiet, 120);
            assert_eq!(
                (next.status, next.reason, next.revision),
                (GoalStatus::Paused, GoalStatusReason::TurnInterrupted, 2)
            );
            assert_eq!(
                (next.accounted_through_ordinal, next.turns_without_progress),
                (3, 0)
            );
            for now in [121, 122] {
                assert_eq!(
                    next_pursuit_step(&next, &[], GoalConversationActivity::Quiet, now),
                    GoalPursuitStep::Idle
                );
            }
        }
    }
}

#[test]
fn goal_c4_a_prompt_withdrawn_before_delivery_is_not_a_turn_end() {
    let withdrawn = GoalTurnObservation {
        withdrawn: true,
        ..turn(4, DurableTurnPhase::Cancelled)
    };
    let next = accounted_goal(
        &active(100),
        &[
            continuation(3, DurableTurnPhase::Completed),
            withdrawn.clone(),
        ],
        GoalConversationActivity::Quiet,
        120,
    );
    assert_eq!(
        (next.status, next.accounted_through_ordinal),
        (GoalStatus::Active, 4)
    );
    assert_eq!(
        next_pursuit_step(&next, &[], GoalConversationActivity::Quiet, 121),
        GoalPursuitStep::Admit
    );
    let after_interrupt = accounted_goal(
        &active(100),
        &[continuation(3, DurableTurnPhase::Interrupted), withdrawn],
        GoalConversationActivity::Quiet,
        120,
    );
    assert_eq!(after_interrupt.reason, GoalStatusReason::TurnInterrupted);
}

#[test]
fn goal_c5_an_interrupt_followed_by_a_waiting_prompt_keeps_the_goal_active() {
    let waiting = GoalTurnObservation {
        dispatch: GoalDispatchState::Pending,
        ..turn(4, DurableTurnPhase::Active)
    };
    let turns = [
        continuation(3, DurableTurnPhase::Interrupted),
        waiting.clone(),
    ];
    let next = accounted_goal(&active(100), &turns, GoalConversationActivity::Quiet, 120);
    assert_eq!(
        (next.status, next.accounted_through_ordinal),
        (GoalStatus::Active, 3)
    );
    assert_eq!(
        next_pursuit_step(&next, &[waiting], GoalConversationActivity::Quiet, 121),
        GoalPursuitStep::Wait
    );
}

#[test]
fn goal_c1_live_provider_work_defers_the_continuation_until_quiescent() {
    let finished = accounted_goal(
        &active(100),
        &[turn(3, DurableTurnPhase::Completed)],
        GoalConversationActivity::Quiet,
        110,
    );
    assert_eq!(
        next_pursuit_step(&finished, &[], GoalConversationActivity::Working, 111),
        GoalPursuitStep::Wait
    );
    assert_eq!(
        next_pursuit_step(&finished, &[], GoalConversationActivity::Quiet, 112),
        GoalPursuitStep::Admit
    );
}

#[test]
fn goal_c1_a_goal_waits_for_a_command_only_after_a_continuation_that_waited() {
    let awaiting = GoalConversationActivity::AwaitingCommand;
    let mut goal = active(100);
    assert_eq!(
        next_pursuit_step(&goal, &[], awaiting, 110),
        GoalPursuitStep::Admit
    );
    for ordinal in 3..3 + 2 * u64::from(MAX_CONTINUATIONS_WITHOUT_PROGRESS) {
        goal = accounted_goal(
            &goal,
            &[continuation(ordinal, DurableTurnPhase::Completed)],
            awaiting,
            110,
        );
        assert_eq!(
            next_pursuit_step(&goal, &[], awaiting, 111),
            GoalPursuitStep::Wait
        );
        assert_eq!(
            next_pursuit_step(&goal, &[], GoalConversationActivity::Quiet, 112),
            GoalPursuitStep::Admit
        );
    }
    let answered = accounted_goal(
        &goal,
        &[turn(90, DurableTurnPhase::Completed)],
        awaiting,
        120,
    );
    assert_eq!(
        next_pursuit_step(&answered, &[], awaiting, 121),
        GoalPursuitStep::Admit
    );
}

#[test]
fn goal_c1_an_ended_task_holds_the_goal_only_for_a_fixed_time_after_its_end() {
    let ended = GoalConversationActivity::AwaitingAnswer {
        ended_at_unix_seconds: 200,
    };
    for (now, step) in [
        (199, GoalPursuitStep::Admit),
        (200, GoalPursuitStep::WaitForAnswer { seconds: 10 }),
        (209, GoalPursuitStep::WaitForAnswer { seconds: 1 }),
        (210, GoalPursuitStep::Admit),
    ] {
        assert_eq!(next_pursuit_step(&active(100), &[], ended, now), step);
    }
}

#[test]
fn goal_c2_one_natural_turn_end_has_one_continuation_identity() {
    let finished = accounted_goal(
        &active(100),
        &[turn(3, DurableTurnPhase::Completed)],
        GoalConversationActivity::Quiet,
        110,
    );
    assert_eq!(
        accounted_goal(
            &finished,
            &[turn(3, DurableTurnPhase::Completed)],
            GoalConversationActivity::Quiet,
            111
        ),
        finished
    );
    assert_eq!(
        crate::continuation_request_id(&finished),
        "goal-continuation:goal-1:3"
    );
    assert_eq!(
        next_pursuit_step(
            &finished,
            &[continuation(4, DurableTurnPhase::Active)],
            GoalConversationActivity::Quiet,
            112
        ),
        GoalPursuitStep::Wait
    );
}

#[test]
fn a_waiting_user_prompt_always_runs_before_the_next_continuation() {
    let goal = active(100);
    let queued = GoalTurnObservation {
        dispatch: GoalDispatchState::Pending,
        ..turn(3, DurableTurnPhase::Active)
    };
    assert_eq!(
        next_pursuit_step(&goal, &[queued], GoalConversationActivity::Quiet, 110),
        GoalPursuitStep::Wait
    );
}

#[test]
fn a_held_continuation_blocks_instead_of_spinning() {
    let goal = active(100);
    let held = GoalTurnObservation {
        dispatch: GoalDispatchState::AwaitingReadiness,
        held: true,
        ..continuation(3, DurableTurnPhase::Active)
    };
    let GoalPursuitStep::Settle(blocked) =
        next_pursuit_step(&goal, &[held], GoalConversationActivity::Quiet, 110)
    else {
        panic!("held continuation must settle the goal");
    };
    assert_eq!(blocked.reason, GoalStatusReason::AdmissionHeld);
    let unreleased = GoalTurnObservation {
        dispatch: GoalDispatchState::AwaitingReadiness,
        ..continuation(3, DurableTurnPhase::Active)
    };
    assert_eq!(
        next_pursuit_step(&goal, &[unreleased], GoalConversationActivity::Quiet, 110),
        GoalPursuitStep::Rewake {
            message_id: "message-3".into()
        }
    );
}

#[test]
fn an_exhausted_budget_settles_before_another_continuation() {
    let goal = active(100);
    let spent = accounted_goal(
        &goal,
        &[GoalTurnObservation {
            tokens: 1_000,
            ..continuation(3, DurableTurnPhase::Completed)
        }],
        GoalConversationActivity::Quiet,
        110,
    );
    let GoalPursuitStep::Settle(limited) =
        next_pursuit_step(&spent, &[], GoalConversationActivity::Quiet, 111)
    else {
        panic!("spent budget must settle the goal");
    };
    assert_eq!(limited.status, GoalStatus::BudgetLimited);
    assert_eq!(limited.reason, GoalStatusReason::TokenBudgetExhausted);
}

#[test]
fn a_paused_goal_does_not_schedule_but_its_running_turn_is_left_alone() {
    let paused = apply_user_command(&active(100), 1, GoalUserCommand::Pause, 110).unwrap();
    let running = continuation(3, DurableTurnPhase::Active);
    assert_eq!(
        next_pursuit_step(&paused, &[running], GoalConversationActivity::Quiet, 120),
        GoalPursuitStep::Idle
    );
}
