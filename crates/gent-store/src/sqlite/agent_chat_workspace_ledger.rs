use gent_ports::{AgentChatWorkspaceLedger, LedgerError};
use gent_types::file_content::FileContent;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationCreated, AgentChatConversationWorktree,
    WorkspaceRecord,
};
use rusqlite::{Transaction, params};

use super::SqliteLedger;
use super::agent_chat_ledger::create_conversation;
use super::agent_chat_ledger::file_edits;
use super::queries::storage_error;

impl AgentChatWorkspaceLedger for SqliteLedger {
    fn create_agent_chat_conversation_in_workspace(
        &self,
        create: &AgentChatConversationCreate,
        workspace: &WorkspaceRecord,
    ) -> Result<AgentChatConversationCreated, LedgerError> {
        create_conversation(self, create, Some(workspace), None, None, false)
    }

    fn create_agent_chat_conversation_placed(
        &self,
        create: &AgentChatConversationCreate,
        workspace: &WorkspaceRecord,
        worktree: Option<&AgentChatConversationWorktree>,
        account_id: Option<&str>,
        temporary: bool,
    ) -> Result<AgentChatConversationCreated, LedgerError> {
        if worktree.is_some_and(|worktree| {
            worktree.path.trim().is_empty()
                || worktree.branch.trim().is_empty()
                || worktree.path.contains('\0')
        }) {
            return Err(LedgerError::Invariant(
                "agent chat worktree binding is invalid".into(),
            ));
        }
        create_conversation(
            self,
            create,
            Some(workspace),
            worktree,
            account_id,
            temporary,
        )
    }

    fn agent_chat_workspace_for_run(
        &self,
        conversation_id: &str,
        run_id: &str,
    ) -> Result<WorkspaceRecord, LedgerError> {
        let connection = self.read()?;
        connection
            .query_row(
                "SELECT w.workspace_id, COALESCE(x.execution_path, w.canonical_path) FROM agent_chat_conversations c JOIN runs r ON r.conversation_id = c.conversation_id JOIN workspaces w ON w.workspace_id = c.workspace_id LEFT JOIN agent_chat_conversation_worktrees x ON x.conversation_id = c.conversation_id WHERE c.conversation_id = ?1 AND r.run_id = ?2",
                params![conversation_id, run_id],
                |row| {
                    Ok(WorkspaceRecord {
                        workspace_id: row.get(0)?,
                        canonical_path: row.get(1)?,
                    })
                },
            )
            .map_err(storage_error)
    }

    fn keep_file_before_edit(
        &self,
        conversation_id: &str,
        path: &str,
        before: &FileContent,
    ) -> Result<bool, LedgerError> {
        file_edits::keep_before(self, conversation_id, path, before)
    }

    fn correct_file_before_edit(
        &self,
        conversation_id: &str,
        path: &str,
        before: &FileContent,
    ) -> Result<(), LedgerError> {
        file_edits::correct_before(self, conversation_id, path, before)
    }
}

pub(super) fn place(
    transaction: &Transaction<'_>,
    create: &AgentChatConversationCreate,
    worktree: Option<&AgentChatConversationWorktree>,
    temporary: bool,
) -> Result<(), LedgerError> {
    if let Some(worktree) = worktree {
        transaction.execute("INSERT INTO agent_chat_conversation_worktrees (conversation_id, execution_path, branch) VALUES (?1, ?2, ?3)", params![create.conversation_id.0, worktree.path, worktree.branch]).map_err(storage_error)?;
    }
    if temporary {
        super::agent_chat_archive::temporary::record(transaction, &create.conversation_id.0)?;
    }
    Ok(())
}
