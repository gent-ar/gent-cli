//! Public provider-neutral read projections backed by the durable agent-chat hierarchy.

use gent_ports::{AgentChatReadLedger, LedgerError};
use gent_types::{
    AgentChatConversationDetail, AgentChatConversationId, AgentChatConversationSummary,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRun, AgentChatRunState,
    AgentChatSelection, NormalizedTranscriptPage,
};
use rusqlite::OptionalExtension;

use super::{SqliteLedger, queries::storage_error, transcript_ledger};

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
}

fn summary(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<AgentChatConversationSummary, LedgerError> {
    let connection = ledger.read()?;
    let open = super::liveness::turn_open("t");
    let queue_delivery = connection.query_row(&format!("SELECT s.provider, s.model, s.effort, s.mode FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id JOIN turns t ON t.run_id = r.run_id WHERE r.conversation_id = ?1 AND {open} ORDER BY t.rowid DESC LIMIT 1"), [conversation_id], |row| selection_at(row, 0)).optional().map_err(storage_error)?.map(|running| running.provider.queue_delivery());
    let (current_run_id, selection) = connection.query_row("SELECT r.run_id, s.provider, s.model, s.effort, s.mode FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = ?1 ORDER BY r.rowid DESC LIMIT 1", [conversation_id], |row| Ok((row.get::<_, String>(0)?, selection_at(row, 1)?))).optional().map_err(storage_error)?.ok_or(LedgerError::Rejected(gent_types::AgentChatRejection::ConversationNotFound))?;
    let earlier = connection.query_row(&format!("SELECT r.run_id, s.provider, s.model, s.effort, s.mode FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id JOIN turns t ON t.run_id = r.run_id WHERE r.conversation_id = ?1 AND r.run_id <> ?2 AND {open} ORDER BY t.rowid DESC LIMIT 1"), [conversation_id, current_run_id.as_str()], |row| Ok((row.get::<_, String>(0)?, selection_at(row, 1)?))).optional().map_err(storage_error)?;
    let selection_pending = super::agent_chat_selection_pending::pending(
        &connection,
        conversation_id,
        &current_run_id,
        earlier,
    )?;
    let selection_applies_next_turn = selection_pending.as_ref().is_some_and(|pending| {
        pending.reason != gent_types::AgentChatSelectionPendingReason::Applying
    });
    let title = metadata(&connection, conversation_id, "title")?;
    let recap = metadata(&connection, conversation_id, "recap")?;
    let (workspace_id, workspace_path, updated_at_unix_ms, containment) = connection
        .query_row(
            "SELECT c.workspace_id, w.canonical_path, c.updated_at_unix_ms, (SELECT g.containment FROM agent_chat_conversation_configs g WHERE g.conversation_id = c.conversation_id ORDER BY g.revision DESC LIMIT 1) FROM agent_chat_conversations c LEFT JOIN workspaces w ON w.workspace_id = c.workspace_id WHERE c.conversation_id = ?1",
            [conversation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, Option<String>>(3)?)),
        )
        .optional()
        .map_err(storage_error)?
        .unwrap_or((None, None, 0, None));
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
        worktree: worktree(&connection, conversation_id)?,
        account_id: super::agent_chat_runs::account(&connection, &current_run_id)?,
        state: super::conversation_state::read(&connection, conversation_id)?,
    })
}

pub(super) fn worktree(
    connection: &rusqlite::Connection,
    conversation_id: &str,
) -> Result<Option<gent_types::AgentChatConversationWorktree>, LedgerError> {
    connection
        .query_row(
            "SELECT execution_path, branch FROM agent_chat_conversation_worktrees WHERE conversation_id = ?1",
            [conversation_id],
            |row| {
                Ok(gent_types::AgentChatConversationWorktree {
                    path: row.get(0)?,
                    branch: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(storage_error)
}

pub(super) fn metadata(
    connection: &rusqlite::Connection,
    conversation_id: &str,
    kind: &str,
) -> Result<Option<String>, LedgerError> {
    connection.query_row("SELECT text FROM conversation_artifacts WHERE conversation_id = ?1 AND kind = ?2 AND status = 'completed' AND text IS NOT NULL ORDER BY rowid DESC LIMIT 1", [conversation_id, kind], |row| row.get(0)).optional().map_err(storage_error)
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

pub(super) fn selection_at(
    row: &rusqlite::Row<'_>,
    start: usize,
) -> rusqlite::Result<AgentChatSelection> {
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
