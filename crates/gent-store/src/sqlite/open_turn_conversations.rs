use gent_ports::{LedgerError, OpenTurnConversation, OpenTurnLedger};
use gent_types::{AgentChatConversationId, AgentChatProvider, comparable_path, path_within};

use super::SqliteLedger;
use super::queries::storage_error;

const EXECUTION_PATHS: &str = "SELECT c.conversation_id, COALESCE(x.execution_path, w.canonical_path) FROM agent_chat_conversations c LEFT JOIN workspaces w ON w.workspace_id = c.workspace_id LEFT JOIN agent_chat_conversation_worktrees x ON x.conversation_id = c.conversation_id WHERE COALESCE(x.execution_path, w.canonical_path) IS NOT NULL ORDER BY c.conversation_id";

impl OpenTurnLedger for SqliteLedger {
    fn open_turn_conversations_within(
        &self,
        directory: &str,
    ) -> Result<Vec<OpenTurnConversation>, LedgerError> {
        let roots = roots(directory);
        let within = self
            .execution_paths()?
            .into_iter()
            .filter(|(_, path)| roots.iter().any(|root| path_within(root, path)))
            .collect::<Vec<_>>();
        let mut open = Vec::new();
        for (conversation_id, execution_path) in within {
            if self.conversation_has_open_turn(&conversation_id)? {
                open.push(OpenTurnConversation {
                    conversation_id: AgentChatConversationId(conversation_id),
                    execution_path,
                });
            }
        }
        Ok(open)
    }
}

impl SqliteLedger {
    pub fn provider_has_open_turn(&self, provider: AgentChatProvider) -> Result<bool, LedgerError> {
        self.read()?
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM turns t JOIN runs r ON r.run_id = t.run_id WHERE r.provider = ?1 AND {})",
                    super::liveness::turn_open("t")
                ),
                [super::reviewed_plan_values::provider(provider)],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    fn execution_paths(&self) -> Result<Vec<(String, String)>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection.prepare(EXECUTION_PATHS).map_err(storage_error)?;
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)
    }
}

fn roots(directory: &str) -> Vec<String> {
    let mut roots = vec![comparable_path(directory)];
    if let Ok(resolved) = std::fs::canonicalize(directory) {
        let resolved = comparable_path(&resolved.to_string_lossy());
        if !roots.contains(&resolved) {
            roots.push(resolved);
        }
    }
    roots
}

#[cfg(test)]
#[path = "open_turn_conversations_tests.rs"]
mod tests;
