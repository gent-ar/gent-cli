use gent_ports::{AgentChatProjectionLedger, LedgerError};
use gent_types::{
    AgentChatConversationId, AgentChatProjectionEvent, AgentChatProjectionPage,
    AgentChatProjectionTail,
};
use rusqlite::{Connection, Row, params};

use super::{SqliteLedger, hidden_turns::HiddenTurns, queries::storage_error};
use tail::latest;

#[path = "projection_tail.rs"]
mod tail;

const MAX_PAGE_LIMIT: u16 = 100;
pub(super) const COLUMNS: &str =
    "SELECT cursor, source_event_id, kind, payload FROM agent_chat_projection_events";

pub(super) fn append_summary(
    connection: &Connection,
    conversation_id: &str,
    source: &str,
) -> Result<(), LedgerError> {
    connection
        .execute(
            "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES (?1, ?2, 'summary', json_object('runId', (SELECT r.run_id FROM runs r JOIN agent_chat_run_selections s ON s.run_id = r.run_id WHERE r.conversation_id = ?1 ORDER BY r.rowid DESC LIMIT 1)))",
            params![conversation_id, format!("summary:{source}")],
        )
        .map(|_| ())
        .map_err(storage_error)
}

#[derive(Debug)]
pub struct SummaryChange {
    pub conversation_id: String,
    pub cursor: u64,
    pub run_id: Option<String>,
}

#[derive(Debug)]
pub struct SummaryChanges {
    pub through_cursor: u64,
    pub changes: Vec<SummaryChange>,
}

const SUMMARY_CHANGES: &str = "
    SELECT p.conversation_id, p.cursor, json_extract(p.payload, '$.runId')
    FROM agent_chat_projection_events p INDEXED BY agent_chat_projection_events_summaries
    WHERE p.kind = 'summary' AND p.cursor > ?1
      AND NOT EXISTS (
        SELECT 1 FROM agent_chat_projection_events later
        WHERE later.conversation_id = p.conversation_id AND later.kind = 'summary'
          AND later.cursor > p.cursor
      )
      AND NOT EXISTS (
        SELECT 1 FROM archived_conversations a WHERE a.conversation_id = p.conversation_id
      )
      AND NOT EXISTS (
        SELECT 1 FROM agent_chat_temporary_conversations t WHERE t.conversation_id = p.conversation_id
      )
    ORDER BY p.cursor LIMIT ?2";

impl SqliteLedger {
    pub fn agent_chat_summary_changes(
        &self,
        after_cursor: u64,
        limit: u16,
    ) -> Result<SummaryChanges, LedgerError> {
        let connection = self.read()?;
        let tail = connection
            .query_row(
                "SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events",
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(storage_error)?
            .max(after_cursor);
        let mut statement = connection
            .prepare_cached(SUMMARY_CHANGES)
            .map_err(storage_error)?;
        let changes = statement
            .query_map(params![after_cursor, limit], |row| {
                Ok(SummaryChange {
                    conversation_id: row.get(0)?,
                    cursor: row.get(1)?,
                    run_id: row.get(2)?,
                })
            })
            .map_err(storage_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let through_cursor = if changes.len() < usize::from(limit) {
            tail
        } else {
            changes.last().map_or(tail, |change| change.cursor)
        };
        Ok(SummaryChanges {
            through_cursor,
            changes,
        })
    }
}

impl AgentChatProjectionLedger for SqliteLedger {
    fn agent_chat_projection_page(
        &self,
        conversation_id: &AgentChatConversationId,
        after_cursor: u64,
        limit: u16,
    ) -> Result<AgentChatProjectionPage, LedgerError> {
        validate_limit(limit)?;
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&format!(
                "{COLUMNS} WHERE conversation_id = ?1 AND cursor > ?2 ORDER BY cursor ASC"
            ))
            .map_err(storage_error)?;
        let mut events = HiddenTurns::load(&connection, &conversation_id.0)?.visible(
            &mut statement,
            params![conversation_id.0, after_cursor],
            usize::from(limit) + 1,
        )?;
        let mut has_next = events.len() > usize::from(limit);
        events.truncate(usize::from(limit));
        has_next |= super::page_budget::truncate(&mut events, super::page_budget::projection_bytes);
        super::historical_tool_output::project(&connection, &mut events)?;
        super::transcript_attachments::attach_to_projection(&connection, &mut events)?;
        Ok(AgentChatProjectionPage {
            conversation_id: conversation_id.0.clone(),
            next_after_cursor: has_next
                .then(|| events.last().map_or(after_cursor, |event| event.cursor)),
            events,
        })
    }

    fn agent_chat_projection_tail(
        &self,
        conversation_id: &AgentChatConversationId,
        transcript_limit: u16,
        activity_limit: u16,
    ) -> Result<AgentChatProjectionTail, LedgerError> {
        validate_limit(transcript_limit)?;
        validate_limit(activity_limit)?;
        let connection = self.read()?;
        let cursor = connection
            .query_row(
                "SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events WHERE conversation_id = ?1",
                [&conversation_id.0],
                |row| row.get::<_, u64>(0),
            )
            .map_err(storage_error)?;
        let (transcript, transcript_truncated) = latest(
            &connection,
            conversation_id,
            "transcript",
            cursor,
            transcript_limit,
        )?;
        let (activity, activity_truncated) = latest(
            &connection,
            conversation_id,
            "activity",
            cursor,
            activity_limit,
        )?;
        Ok(AgentChatProjectionTail {
            conversation_id: conversation_id.0.clone(),
            cursor,
            transcript,
            activity,
            transcript_truncated,
            activity_truncated,
        })
    }
}

fn validate_limit(limit: u16) -> Result<(), LedgerError> {
    if limit == 0 || limit > MAX_PAGE_LIMIT {
        return Err(LedgerError::Invariant(
            "projection page limit is invalid".into(),
        ));
    }
    Ok(())
}

pub(super) fn event(row: &Row<'_>) -> rusqlite::Result<AgentChatProjectionEvent> {
    Ok(AgentChatProjectionEvent {
        cursor: row.get(0)?,
        source_event_id: row.get(1)?,
        kind: row.get(2)?,
        payload: serde_json::from_str(&row.get::<_, String>(3)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
    })
}

#[cfg(test)]
#[path = "agent_chat_projection_summary_tests.rs"]
mod summary_tests;
