use std::path::PathBuf;

use gent_types::GoalReportOutcome;
use serde_json::{Value, json};

use crate::{cli_error::CliError, goal_cli};

pub(crate) async fn call(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    conversation_id: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let result = dispatch(data_dir, no_autostart, conversation_id, name, args).await;
    result.map_err(|error| {
        let code = error
            .downcast_ref::<CliError>()
            .and_then(CliError::code)
            .unwrap_or("goalUnavailable");
        json!({"code": code, "message": error.to_string()})
            .to_string()
            .into()
    })
}

async fn dispatch(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    conversation_id: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let conversation = conversation_id
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            refused(
                "goalConversationMissing",
                "gentd did not bind this MCP server to a conversation",
            )
        })?;
    let current = goal_cli::current(data_dir.clone(), no_autostart, conversation).await?;
    match name {
        "gent_goal_get" => Ok(json!({ "goal": current })),
        "gent_goal_set" => {
            let replace = args.get("replace").and_then(Value::as_bool) == Some(true);
            if !replace
                && current
                    .as_ref()
                    .is_some_and(|goal| !goal.status.is_terminal())
            {
                return Err(refused(
                    "goalAlreadySet",
                    "this conversation already has an unfinished goal; pass replace true only if the user asked to replace it or moved on to different work",
                ));
            }
            let objective = args
                .get("objective")
                .and_then(Value::as_str)
                .ok_or_else(|| refused("goalInvalid", "objective is required"))?;
            let goal = goal_cli::set(
                data_dir,
                no_autostart,
                conversation,
                objective.to_owned(),
                args.get("tokenBudget").and_then(Value::as_u64),
            )
            .await?;
            Ok(json!({ "goal": goal }))
        }
        "gent_goal_update" => {
            let outcome = match args.get("status").and_then(Value::as_str) {
                Some("complete") => GoalReportOutcome::Complete,
                Some("blocked") => GoalReportOutcome::Blocked,
                Some("active") => GoalReportOutcome::Resumed,
                _ => {
                    return Err(refused(
                        "goalInvalid",
                        "status must be complete, blocked or active",
                    ));
                }
            };
            let goal = current
                .filter(|goal| {
                    args.get("goalId")
                        .and_then(Value::as_str)
                        .is_none_or(|id| id == goal.binding.goal_id)
                })
                .ok_or_else(|| refused("goalMissing", "this conversation has no such goal"))?;
            let goal = goal_cli::report(
                data_dir,
                no_autostart,
                goal.binding.goal_id,
                outcome,
                args.get("note").and_then(Value::as_str).map(str::to_owned),
            )
            .await?;
            Ok(json!({ "goal": goal }))
        }
        _ => Err("unknown Gent goal tool".into()),
    }
}

fn refused(code: &str, message: &str) -> Box<dyn std::error::Error> {
    CliError::daemon(code, message).into()
}

#[cfg(all(test, unix))]
#[path = "goal_mcp_tools_tests.rs"]
mod tests;
