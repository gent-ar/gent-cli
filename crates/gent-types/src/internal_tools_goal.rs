use serde_json::{Value, json};

pub const GOAL_SERVER_NAME: &str = "gent-goal";

const GET_DESCRIPTION: &str = "Read this conversation's Gent goal: its objective, status \
(active, paused, blocked, usageLimited, budgetLimited or complete), tokens used and token budget. \
Returns null when the conversation has no goal.";

const SET_DESCRIPTION: &str = "Set the persistent goal Gent keeps this conversation working on. \
Only call this when the user asks for an objective that should outlast this turn, such as \"keep \
going until the tests pass\"; never invent one, and never set a goal for ordinary one-off \
requests. While the goal is active Gent sends a continuation prompt each time you finish a turn \
without completing it, so phrase the objective so that you can tell when it is achieved. Refused \
with goalAlreadySet while the conversation has an unfinished goal, unless replace is true. A tokenBudget stops \
the goal once that many tokens are used. Never use a goal to keep yourself busy or to spawn \
open-ended or endless work.";

const UPDATE_DESCRIPTION: &str = "Report on this conversation's active Gent goal. Call it with \
status \"complete\" as soon as the objective is fully achieved, which stops further \
continuations; do not keep working or start new work after that. Call it with status \"blocked\" \
and a short note when you cannot make progress without the user, which also stops \
continuations until the user resumes the goal.";

pub(crate) fn goal_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "gent_goal_get",
            "description": GET_DESCRIPTION,
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "gent_goal_set",
            "description": SET_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["objective"],
                "properties": {
                    "objective": {"type": "string", "maxLength": crate::MAX_GOAL_OBJECTIVE_BYTES, "description": "What the conversation should achieve, stated so completion is checkable"},
                    "tokenBudget": {"type": "integer", "minimum": 1, "description": "Stop pursuing the goal after this many tokens [default: no budget]"},
                    "replace": {"type": "boolean", "description": "Replace an active goal the user set earlier [default: false]"}
                }
            }
        }),
        json!({
            "name": "gent_goal_update",
            "description": UPDATE_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["status"],
                "properties": {
                    "status": {"type": "string", "enum": ["complete", "blocked"]},
                    "note": {"type": "string", "maxLength": crate::MAX_GOAL_NOTE_BYTES, "description": "What was achieved, or why you are blocked"},
                    "goalId": {"type": "string", "description": "The goal id from the continuation prompt [default: this conversation's goal]"}
                }
            }
        }),
    ]
}
