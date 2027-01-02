use gent_ports::LedgerError;
use gent_types::{GoalRecord, GoalStatus};
use rusqlite::{Transaction, params};

use super::super::queries::storage_error;
use super::{conflict, valid};

pub(super) const COLUMNS: &str = "SELECT COALESCE(c.record_json, g.record_json) FROM conversation_goals g LEFT JOIN conversation_goal_records c ON c.goal_id = g.goal_id AND c.revision = g.revision";

pub(super) fn encode(tx: &Transaction<'_>, goal: &GoalRecord) -> Result<String, LedgerError> {
    let current = serde_json::to_string(goal).map_err(storage_error)?;
    let Some(released) = goal.released() else {
        return Ok(current);
    };
    tx.execute(
        "INSERT OR REPLACE INTO conversation_goal_records (goal_id, revision, record_json) VALUES (?1, ?2, ?3)",
        params![goal.binding.goal_id, goal.revision, current],
    )
    .map_err(storage_error)?;
    serde_json::to_string(&released).map_err(storage_error)
}

pub(super) fn decode(json: &str) -> Result<GoalRecord, LedgerError> {
    let goal: GoalRecord = serde_json::from_str(json).map_err(|_| conflict("stored goal"))?;
    valid(&goal)?;
    Ok(goal)
}

pub(super) const fn status_name(status: GoalStatus) -> &'static str {
    match status {
        GoalStatus::Active => "active",
        GoalStatus::Paused => "paused",
        GoalStatus::Blocked => "blocked",
        GoalStatus::UsageLimited => "usageLimited",
        GoalStatus::BudgetLimited => "budgetLimited",
        GoalStatus::SetAside => "setAside",
        GoalStatus::Complete => "complete",
        GoalStatus::Cleared => "cleared",
    }
}
