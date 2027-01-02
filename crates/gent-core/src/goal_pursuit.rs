use gent_ports::MAX_GOAL_TURN_OBSERVATIONS;
use gent_types::{
    DurableTurnPhase, GoalConversationActivity, GoalDispatchState, GoalRecord, GoalStatus,
    GoalStatusReason, GoalTurnObservation, ProviderFailureClassification,
};

use crate::goal::transition;

pub const MAX_CONTINUATIONS_WITHOUT_PROGRESS: u16 = 20;
pub const MAX_STALLED_CONTINUATIONS: u16 = 2;
const STALLED_CONTINUATION_COST: u16 =
    MAX_CONTINUATIONS_WITHOUT_PROGRESS / MAX_STALLED_CONTINUATIONS;
pub const PROVIDER_ANSWER_SECONDS: u64 = 10;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoalPursuitStep {
    Idle,
    Wait,
    WaitForAnswer { seconds: u64 },
    Rewake { message_id: String },
    Settle(GoalRecord),
    Admit,
}

#[must_use]
pub fn accounted_goal(
    current: &GoalRecord,
    turns: &[GoalTurnObservation],
    activity: GoalConversationActivity,
    now: u64,
) -> GoalRecord {
    let mut next = current.clone();
    let mut cut_short = false;
    for turn in turns {
        if turn.ordinal <= next.accounted_through_ordinal {
            continue;
        }
        if !turn.withdrawn {
            cut_short = false;
        }
        if !turn.phase.is_terminal() {
            break;
        }
        next.accounted_through_ordinal = turn.ordinal;
        if next.status != GoalStatus::Active || turn.withdrawn {
            continue;
        }
        next.tokens_used = next.tokens_used.saturating_add(turn.tokens);
        match turn.phase {
            DurableTurnPhase::Completed if continues(&next, turn) => {
                next.turns_without_progress = match activity {
                    GoalConversationActivity::AwaitingCommand => next.turns_without_progress.max(1),
                    GoalConversationActivity::Quiet if !turn.called_tool => next
                        .turns_without_progress
                        .saturating_add(STALLED_CONTINUATION_COST),
                    _ => next.turns_without_progress.saturating_add(1),
                };
            }
            DurableTurnPhase::Completed => next.turns_without_progress = 0,
            DurableTurnPhase::Failed if turn.dispatch != GoalDispatchState::Unprovable => {
                let (status, reason) = failure_status(turn.failure);
                next = transition(&next, status, reason, now);
                next.revision = current.revision;
            }
            _ => cut_short = true,
        }
    }
    if cut_short && turns.len() < MAX_GOAL_TURN_OBSERVATIONS {
        next = transition(
            &next,
            GoalStatus::Paused,
            GoalStatusReason::TurnInterrupted,
            now,
        );
    }
    if next == *current {
        return next;
    }
    next.revision = current.revision.saturating_add(1);
    next.updated_at = now.max(current.updated_at);
    next
}

#[must_use]
pub fn next_pursuit_step(
    current: &GoalRecord,
    turns: &[GoalTurnObservation],
    activity: GoalConversationActivity,
    now: u64,
) -> GoalPursuitStep {
    if current.status != GoalStatus::Active {
        return GoalPursuitStep::Idle;
    }
    if let Some(turn) = turns.iter().find(|turn| !turn.phase.is_terminal()) {
        if !continues(current, turn) {
            return GoalPursuitStep::Wait;
        }
        if turn.held {
            return GoalPursuitStep::Settle(transition(
                current,
                GoalStatus::Blocked,
                GoalStatusReason::AdmissionHeld,
                now,
            ));
        }
        if turn.dispatch == GoalDispatchState::AwaitingReadiness {
            return GoalPursuitStep::Rewake {
                message_id: turn.message_id.clone(),
            };
        }
        return GoalPursuitStep::Wait;
    }
    match activity {
        GoalConversationActivity::Working => return GoalPursuitStep::Wait,
        _ if waits_for_command(current, activity) => return GoalPursuitStep::Wait,
        GoalConversationActivity::AwaitingAnswer {
            ended_at_unix_seconds: ended_at,
        } if (ended_at..ended_at + PROVIDER_ANSWER_SECONDS).contains(&now) => {
            return GoalPursuitStep::WaitForAnswer {
                seconds: ended_at + PROVIDER_ANSWER_SECONDS - now,
            };
        }
        _ => {}
    }
    if current.budget_exhausted() {
        return GoalPursuitStep::Settle(transition(
            current,
            GoalStatus::BudgetLimited,
            GoalStatusReason::TokenBudgetExhausted,
            now,
        ));
    }
    if current.turns_without_progress >= MAX_CONTINUATIONS_WITHOUT_PROGRESS {
        return GoalPursuitStep::Settle(transition(
            current,
            GoalStatus::Paused,
            GoalStatusReason::NoProgressLimit,
            now,
        ));
    }
    GoalPursuitStep::Admit
}

#[must_use]
pub fn waits_for_command(goal: &GoalRecord, activity: GoalConversationActivity) -> bool {
    goal.status == GoalStatus::Active
        && goal.turns_without_progress > 0
        && activity == GoalConversationActivity::AwaitingCommand
}

#[must_use]
pub fn blocked_admission(current: &GoalRecord, now: u64) -> Option<GoalRecord> {
    (current.status == GoalStatus::Active).then(|| {
        transition(
            current,
            GoalStatus::Blocked,
            GoalStatusReason::AdmissionHeld,
            now,
        )
    })
}

#[must_use]
pub fn continuation_request_id(goal: &GoalRecord) -> String {
    format!(
        "goal-continuation:{}:{}",
        goal.binding.goal_id, goal.accounted_through_ordinal
    )
}

#[must_use]
pub fn continuation_prompt(goal: &GoalRecord) -> String {
    format!(
        "Continue autonomously toward the active Gent goal.\nObjective: {:?}\nGoal id: {}\n\
         First compare the objective with what is already done. If it is fully achieved, call the \
         `gent_goal_update` tool from the `gent-goal` MCP server with goalId \"{}\" and status \
         \"complete\" now. If you cannot make further progress without the user, call it with \
         status \"blocked\" and a short note explaining why. Saying so only in text does not \
         settle the goal. Otherwise take the next concrete step now. Obey Gent permissions and stop for required \
         user decisions. If you are only waiting for a running command, agent or chat, end your \
         turn without calling any tool and do not poll it: Gent continues you when it finishes.",
        goal.objective, goal.binding.goal_id, goal.binding.goal_id
    )
}

fn continues(goal: &GoalRecord, turn: &GoalTurnObservation) -> bool {
    turn.continuation_of.as_deref() == Some(goal.binding.goal_id.as_str())
}

const fn failure_status(
    failure: Option<ProviderFailureClassification>,
) -> (GoalStatus, GoalStatusReason) {
    match failure {
        Some(ProviderFailureClassification::Authentication) => (
            GoalStatus::Blocked,
            GoalStatusReason::ProviderAuthentication,
        ),
        Some(ProviderFailureClassification::RateLimited) => (
            GoalStatus::UsageLimited,
            GoalStatusReason::ProviderUsageLimit,
        ),
        Some(ProviderFailureClassification::ContextLimit) => {
            (GoalStatus::Blocked, GoalStatusReason::ProviderContextLimit)
        }
        _ => (GoalStatus::Blocked, GoalStatusReason::ProviderFailed),
    }
}
