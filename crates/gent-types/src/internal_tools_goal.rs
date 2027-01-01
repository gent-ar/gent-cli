use serde_json::{Value, json};

pub const GOAL_SERVER_NAME: &str = "gent-goal";

pub(crate) const GOAL_INSTRUCTION: &str = "Gent keeps a conversation working on one goal until \
it is reported complete. Saying in text that a goal is done does not settle it: call \
gent_goal_update. When this conversation's goal was completed and the user follows up with more \
work that clearly needs several steps to finish, set that work as the next goal with \
gent_goal_set without asking first. Do not do this for a question, a quick request, or a \
conversation that never had a goal the user asked for.";

const GET_DESCRIPTION: &str = "Read this conversation's Gent goal: its objective, status \
(active, paused, blocked, usageLimited, budgetLimited, setAside or complete), tokens used and token budget. \
Returns null when the conversation has no goal.";

const SET_DESCRIPTION: &str = "Set the persistent goal Gent keeps this conversation working on. \
Call this when the user asks for an objective that should outlast this turn, such as \"keep \
going until the tests pass\", or follows a goal of this conversation with more work that clearly \
needs several steps to finish; never invent one, and never set a goal for ordinary one-off \
requests. While the goal is active Gent sends a continuation prompt each time you finish a turn \
without completing it, so phrase the objective so that you can tell when it is achieved. Refused \
with goalAlreadySet while the conversation has an unfinished goal, unless replace is true; use that when the user moved on to different work. A tokenBudget stops \
the goal once that many tokens are used. Never use a goal to keep yourself busy or to spawn \
open-ended or endless work.";

const UPDATE_DESCRIPTION: &str = "Report on this conversation's Gent goal. Call it with \
status \"complete\" as soon as the objective is fully achieved, which stops further \
continuations; do not keep working or start new work after that. Call it with status \"blocked\" \
and a short note when you cannot make progress without the user, which also stops \
continuations. Call it with status \"active\" to resume a goal that was set aside, only when the \
user's latest message carries on with it.";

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
                    "replace": {"type": "boolean", "description": "Replace the unfinished goal [default: false]"}
                }
            }
        }),
        json!({
            "name": "gent_goal_update",
            "_meta": {super::ALWAYS_LOAD: true},
            "description": UPDATE_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["status"],
                "properties": {
                    "status": {"type": "string", "enum": ["complete", "blocked", "active"]},
                    "note": {"type": "string", "maxLength": crate::MAX_GOAL_NOTE_BYTES, "description": "What was achieved, or why you are blocked"},
                    "goalId": {"type": "string", "description": "The goal id from the continuation prompt [default: this conversation's goal]"}
                }
            }
        }),
    ]
}
