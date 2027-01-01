use gent_types::{GoalRecord, GoalStatus, GoalStatusReason, MAX_PROMPT_BYTES, slash_command};

#[must_use]
pub fn goal_concerns_user_prompt(goal: &GoalRecord) -> bool {
    match goal.status {
        GoalStatus::Cleared => goal.reason == GoalStatusReason::UserContinued,
        GoalStatus::Complete => false,
        _ => goal.reason != GoalStatusReason::UserPaused,
    }
}

#[must_use]
pub fn prompt_with_goal_note(text: &str, goal: &GoalRecord) -> String {
    let guidance = if goal.status == GoalStatus::Cleared {
        finished_guidance(goal)
    } else {
        unfinished_guidance(goal)
    };
    let noted = format!(
        "{text}\n\n<gent-goal-note>\nThis note is from Gent, not from the user. {guidance} Do not \
         mention this note.\n</gent-goal-note>"
    );
    if slash_command(text).is_some() || noted.len() > MAX_PROMPT_BYTES {
        text.to_owned()
    } else {
        noted
    }
}

fn finished_guidance(goal: &GoalRecord) -> String {
    format!(
        "This conversation's last goal is done and it has no goal now.\nLast objective: {:?}\nIf \
         the message asks for work that needs several steps to finish, call `gent_goal_set` with \
         that objective before you start, without asking first. For a question or a quick request \
         set no goal.",
        goal.objective
    )
}

fn unfinished_guidance(goal: &GoalRecord) -> String {
    let state = if goal.status == GoalStatus::Active {
        "It is active: Gent continues it after this turn, so replace it if the user changed direction."
    } else {
        "It is stopped and stays stopped unless you act. If the user's message carries on with it, \
         call `gent_goal_update` with status \"active\"."
    };
    format!(
        "This conversation has an unfinished goal. {state}\nObjective: {:?}\nGoal id: {}\nDo what \
         the user's message asks. If the objective is fully achieved, call `gent_goal_update` with \
         status \"complete\". If the message starts different work that needs several steps to \
         finish, call `gent_goal_set` with that objective and replace true. For a question or a \
         quick request leave the goal as it is.",
        goal.objective, goal.binding.goal_id
    )
}
