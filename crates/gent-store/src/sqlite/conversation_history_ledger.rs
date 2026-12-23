use gent_ports::{ConversationHistoryLedger, LedgerError};
use gent_types::bounded_excerpt;
use gent_types::conversation_delegation::{ConversationHistoryEntry, ConversationHistoryPage};
use rusqlite::params;

use super::SqliteLedger;
use super::queries::storage_error;
use super::transcript_settlement::SUPERSEDED_PARTIAL;

impl ConversationHistoryLedger for SqliteLedger {
    fn conversation_history_page(
        &self,
        conversation_id: &str,
        before_ordinal: Option<u64>,
        max_bytes: usize,
    ) -> Result<ConversationHistoryPage, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&format!(
                "SELECT e.cursor, json_quote(e.kind), e.text FROM agent_chat_transcript_events e WHERE e.conversation_id = ?1 AND (?2 IS NULL OR e.cursor < ?2) AND e.kind <> 'thinking' AND NOT ({SUPERSEDED_PARTIAL}) AND {} ORDER BY e.cursor DESC",
                super::hidden_turns::visible_turn!("e.turn_id")
            ))
            .map_err(storage_error)?;
        let mut rows = statement
            .query(params![conversation_id, before_ordinal])
            .map_err(storage_error)?;
        let mut page = ConversationHistoryPage {
            conversation_id: conversation_id.to_owned(),
            entries: Vec::new(),
            earlier_before_ordinal: None,
        };
        let mut remaining = max_bytes;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let text: String = row.get(2).map_err(storage_error)?;
            if text.len() > remaining && !page.entries.is_empty() {
                page.earlier_before_ordinal = page.entries.last().map(|entry| entry.ordinal);
                break;
            }
            let truncated = text.len() > remaining;
            let text = bounded_excerpt(&text, remaining);
            remaining -= text.len();
            page.entries.push(ConversationHistoryEntry {
                ordinal: row.get(0).map_err(storage_error)?,
                kind: serde_json::from_str(&row.get::<_, String>(1).map_err(storage_error)?)
                    .map_err(storage_error)?,
                text,
                truncated,
            });
        }
        page.entries.reverse();
        Ok(page)
    }
}
