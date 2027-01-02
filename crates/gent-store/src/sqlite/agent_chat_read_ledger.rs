//! Public provider-neutral read projections backed by the durable agent-chat hierarchy.

use gent_ports::{AgentChatReadLedger, LedgerError};
use gent_types::{
    AgentChatConversationDetail, AgentChatConversationId, AgentChatConversationSummary,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRun, AgentChatRunState,
    AgentChatSelection, NormalizedTranscriptPage,
};
use rusqlite::{Connection, Row};

use super::{
    SqliteLedger, cached_statements::first_row, queries::storage_error, transcript_ledger,
    transcript_settlement::last_turn,
};

const CURRENT_RUN: &str = "SELECT r.run_id, s.provider, s.model, s.effort, s.mode FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = ?1 ORDER BY r.rowid DESC LIMIT 1";
const PLACE: &str = "SELECT c.workspace_id, w.canonical_path, c.updated_at_unix_ms, (SELECT g.containment FROM agent_chat_conversation_configs g WHERE g.conversation_id = c.conversation_id ORDER BY g.revision DESC LIMIT 1) FROM agent_chat_conversations c LEFT JOIN workspaces w ON w.workspace_id = c.workspace_id WHERE c.conversation_id = ?1";
const WORKTREE: &str = "SELECT execution_path, branch FROM agent_chat_conversation_worktrees WHERE conversation_id = ?1";
const METADATA: &str = "SELECT text FROM conversation_artifacts WHERE conversation_id = ?1 AND kind = ?2 AND status = 'completed' AND text IS NOT NULL ORDER BY rowid DESC LIMIT 1";

fn open_turns_query() -> String {
    format!(
        "SELECT s.run_id, s.provider, s.model, s.effort, s.mode FROM turns t JOIN agent_chat_run_selections s ON s.run_id = t.run_id WHERE t.conversation_id = ?1 AND {} ORDER BY t.rowid DESC",
        super::liveness::turn_open("t")
    )
}

impl AgentChatReadLedger for SqliteLedger {
    fn read_agent_chat_summary(
        &self,
        conversation_id: &str,
    ) -> Result<AgentChatConversationSummary, LedgerError> {
        summary(self, conversation_id)
    }

    fn read_agent_chat_detail(
        &self,
        conversation_id: &str,
    ) -> Result<AgentChatConversationDetail, LedgerError> {
        detail(self, conversation_id)
    }

    fn read_agent_chat_transcript(
        &self,
        conversation_id: &str,
        after_cursor: Option<u64>,
        limit: u16,
    ) -> Result<NormalizedTranscriptPage, LedgerError> {
        transcript_ledger::page(
            self,
            &AgentChatConversationId(conversation_id.into()),
            after_cursor.unwrap_or_default(),
            limit,
        )
    }

    fn agent_chat_conversation_discarded(
        &self,
        conversation_id: &str,
    ) -> Result<bool, LedgerError> {
        super::agent_chat_archive::temporary::is_discarded(&*self.read()?, conversation_id)
    }

    fn agent_chat_conversation_temporary(
        &self,
        conversation_id: &str,
    ) -> Result<bool, LedgerError> {
        super::agent_chat_archive::temporary::is_temporary(&*self.read()?, conversation_id)
    }
}

fn summary(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<AgentChatConversationSummary, LedgerError> {
    let connection = ledger.read()?;
    let (current_run_id, selection) =
        first_row(&connection, CURRENT_RUN, [conversation_id], selected_run)?.ok_or(
            LedgerError::Rejected(gent_types::AgentChatRejection::ConversationNotFound),
        )?;
    let open = open_turns(&connection, conversation_id)?;
    let earlier = open.iter().find(|(run_id, _)| *run_id != current_run_id);
    let queue_delivery = earlier
        .or(open.first())
        .map(|(run_id, running)| {
            super::agent_chat_steer_target::delivery_into(
                &connection,
                conversation_id,
                run_id,
                running.provider,
            )
        })
        .transpose()?;
    let selection_pending = super::agent_chat_selection_pending::pending(
        &connection,
        conversation_id,
        &current_run_id,
        earlier.cloned(),
    )?;
    let selection_applies_next_turn = selection_pending.as_ref().is_some_and(|pending| {
        pending.reason != gent_types::AgentChatSelectionPendingReason::Applying
    });
    let title = metadata(&connection, conversation_id, "title")?;
    let recap = metadata(&connection, conversation_id, "recap")?;
    let (workspace_id, workspace_path, updated_at_unix_ms, containment) =
        first_row(&connection, PLACE, [conversation_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .unwrap_or((None, None, 0, None));
    let worktree = worktree(&connection, conversation_id)?;
    let edited_files = super::task_facts::edited_files::current(
        &connection,
        conversation_id,
        &current_run_id,
        worktree
            .as_ref()
            .map(|worktree| worktree.path.as_str())
            .or(workspace_path.as_deref()),
    )?;
    let goal = super::goal_ledger::turns::summary(&connection, conversation_id)?;
    let last = last_turn::ended(&connection, conversation_id)?;
    let last_turn_cause = match &last {
        Some(last) => last_turn::cause(&connection, conversation_id, last)?,
        None => None,
    };
    let asks_user = match &last {
        Some(last)
            if goal.as_ref().is_none_or(|goal| {
                goal.status != gent_types::GoalStatus::Active || goal.waits_for_command
            }) =>
        {
            last_turn::asks_user(&connection, conversation_id, last)?
        }
        _ => false,
    };
    let tasks = super::task_facts::carry_overs::read(&connection, conversation_id)?;
    Ok(AgentChatConversationSummary {
        conversation_id: conversation_id.into(),
        title,
        recap,
        workspace_id,
        workspace_path,
        mcp_server_count: 0,
        mcp_server_names: Vec::new(),
        updated_at_unix_ms,
        selection,
        selection_applies_next_turn,
        selection_pending,
        queue_delivery,
        containment: if containment.as_deref() == Some("sandboxed") {
            gent_types::Containment::Sandboxed
        } else {
            gent_types::Containment::Unsandboxed
        },
        live_turn: super::projection_liveness::live_turn(&connection, conversation_id)?,
        worktree,
        account_id: super::agent_chat_runs::account(&connection, &current_run_id)?,
        state: super::conversation_state::read(&connection, conversation_id)?,
        open_tasks: tasks.open,
        goal,
        edited_files,
        carried_to: tasks.carried_to,
        carried_from: tasks.carried_from,
        asks_user,
        last_turn_cause,
        last_turn_ended: last.as_ref().and_then(last_turn::LastTurn::end),
        background_work: super::background_tools::running(&connection, conversation_id)?,
    })
}

fn open_turns(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Vec<(String, AgentChatSelection)>, LedgerError> {
    connection
        .prepare_cached(&open_turns_query())
        .map_err(storage_error)?
        .query_map([conversation_id], selected_run)
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn selected_run(row: &Row<'_>) -> rusqlite::Result<(String, AgentChatSelection)> {
    Ok((row.get(0)?, selection_at(row, 1)?))
}

pub(super) fn worktree(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<gent_types::AgentChatConversationWorktree>, LedgerError> {
    first_row(connection, WORKTREE, [conversation_id], |row| {
        Ok(gent_types::AgentChatConversationWorktree {
            path: row.get(0)?,
            branch: row.get(1)?,
        })
    })
}

pub(super) fn metadata(
    connection: &Connection,
    conversation_id: &str,
    kind: &str,
) -> Result<Option<String>, LedgerError> {
    first_row(connection, METADATA, [conversation_id, kind], |row| {
        row.get(0)
    })
}

fn detail(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<AgentChatConversationDetail, LedgerError> {
    let summary = summary(ledger, conversation_id)?;
    let connection = ledger.read()?;
    let mut statement = connection.prepare("SELECT r.run_id, r.parent_run_id, s.provider, s.model, s.effort, s.mode, a.account_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id LEFT JOIN agent_chat_run_accounts a ON a.run_id = r.run_id WHERE r.conversation_id = ?1 ORDER BY r.rowid ASC").map_err(storage_error)?;
    let runs = statement
        .query_map([conversation_id], |row| {
            Ok(AgentChatRun {
                run_id: row.get(0)?,
                parent_run_id: row.get(1)?,
                selection: selection_at(row, 2)?,
                state: AgentChatRunState::Idle,
                account_id: row.get(6)?,
            })
        })
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    let current_run_id = runs.last().map(|run| run.run_id.clone()).ok_or_else(|| {
        LedgerError::Invariant("agent chat conversation has no selected run".into())
    })?;
    Ok(AgentChatConversationDetail {
        summary,
        current_run_id,
        runs,
    })
}

pub(super) fn selection_at(row: &Row<'_>, start: usize) -> rusqlite::Result<AgentChatSelection> {
    Ok(AgentChatSelection {
        provider: provider(&row.get::<_, String>(start)?).map_err(to_sql_error)?,
        model: row.get(start + 1)?,
        effort: effort(&row.get::<_, String>(start + 2)?).map_err(to_sql_error)?,
        mode: mode(&row.get::<_, String>(start + 3)?).map_err(to_sql_error)?,
    })
}

pub(super) fn provider(value: &str) -> Result<AgentChatProvider, LedgerError> {
    match value {
        "claude" => Ok(AgentChatProvider::Claude),
        "codex" => Ok(AgentChatProvider::Codex),
        "claurst" => Ok(AgentChatProvider::Claurst),
        _ => Err(LedgerError::Storage("unknown agent chat provider".into())),
    }
}

fn effort(value: &str) -> Result<AgentChatEffort, LedgerError> {
    match value {
        "low" => Ok(AgentChatEffort::Low),
        "medium" => Ok(AgentChatEffort::Medium),
        "high" => Ok(AgentChatEffort::High),
        "xhigh" => Ok(AgentChatEffort::XHigh),
        "max" => Ok(AgentChatEffort::Max),
        "ultra" => Ok(AgentChatEffort::Ultra),
        _ => Err(LedgerError::Storage("unknown agent chat effort".into())),
    }
}

fn mode(value: &str) -> Result<AgentChatMode, LedgerError> {
    match value {
        "ask" => Ok(AgentChatMode::Ask),
        "plan" => Ok(AgentChatMode::Plan),
        "agent" => Ok(AgentChatMode::Agent),
        _ => Err(LedgerError::Storage("unknown agent chat mode".into())),
    }
}

fn to_sql_error(error: LedgerError) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

#[cfg(test)]
#[path = "agent_chat_read_cost_tests.rs"]
mod cost_tests;
