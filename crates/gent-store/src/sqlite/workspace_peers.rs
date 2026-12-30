use gent_ports::LedgerError;
use rusqlite::params;

use super::{SqliteLedger, queries::storage_error};

const PEERS: &str = "
    SELECT c.conversation_id
    FROM agent_chat_conversations own
    JOIN agent_chat_conversations c ON c.workspace_id = own.workspace_id
    WHERE own.conversation_id = ?1 AND c.conversation_id <> ?1
      AND NOT EXISTS (
        SELECT 1 FROM archived_conversations a WHERE a.conversation_id = c.conversation_id)
      AND NOT EXISTS (
        SELECT 1 FROM agent_chat_temporary_conversations t WHERE t.conversation_id = c.conversation_id)
      AND NOT EXISTS (
        SELECT 1 FROM agent_chat_conversation_states s
        WHERE s.conversation_id = c.conversation_id AND s.archived_at_unix_ms IS NOT NULL)
      AND NOT EXISTS (
        SELECT 1 FROM agent_chat_conversation_links l
        WHERE (l.parent_conversation_id = ?1 AND l.child_conversation_id = c.conversation_id)
           OR (l.child_conversation_id = ?1 AND l.parent_conversation_id = c.conversation_id))
    ORDER BY c.updated_at_unix_ms DESC, c.conversation_id
    LIMIT ?2";

impl SqliteLedger {
    pub fn workspace_peers(
        &self,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<String>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection.prepare_cached(PEERS).map_err(storage_error)?;
        statement
            .query_map(params![conversation_id, limit], |row| row.get(0))
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)
    }
}
