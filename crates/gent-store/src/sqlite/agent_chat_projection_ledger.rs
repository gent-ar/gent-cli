use std::collections::HashSet;

use gent_ports::{AgentChatProjectionLedger, LedgerError};
use gent_types::{
    AgentChatConversationId, AgentChatProjectionEvent, AgentChatProjectionPage,
    AgentChatProjectionTail,
};
use rusqlite::{Connection, Row, params};

use super::{SqliteLedger, queries::storage_error};

const MAX_PAGE_LIMIT: u16 = 100;
const LATEST_CHUNK_ROWS: usize = 256;
pub(super) const COLUMNS: &str =
    "SELECT cursor, source_event_id, kind, payload FROM agent_chat_projection_events";
pub(super) const LATEST_CHUNK: &str = "SELECT cursor, source_event_id, kind, payload FROM agent_chat_projection_events WHERE conversation_id = ?1 AND (kind = ?2 OR (?2 = 'activity' AND kind = 'lifecycle' AND json_extract(payload, '$.lifecycle.event.type') = 'toolOutputDelta')) AND cursor < ?3 ORDER BY cursor DESC LIMIT ?4";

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

// Follow can start at zero after an app restart. Look up each conversation's
// latest summary with the (conversation_id, kind, cursor) index, even when the
// cursor range spans millions of unrelated activity and transcript events.
const SUMMARY_CHANGES: &str = "
    SELECT c.conversation_id, e.cursor, json_extract(e.payload, '$.runId')
    FROM agent_chat_conversations c
    JOIN agent_chat_projection_events e ON e.cursor = (
        SELECT p.cursor FROM agent_chat_projection_events p
        WHERE p.conversation_id = c.conversation_id AND p.kind = 'summary'
          AND p.cursor > ?1 AND p.cursor <= ?2
        ORDER BY p.cursor DESC LIMIT 1
    )
    WHERE NOT EXISTS (
        SELECT 1 FROM archived_conversations a WHERE a.conversation_id = c.conversation_id
    )
    ORDER BY e.cursor LIMIT ?3";

impl SqliteLedger {
    pub fn agent_chat_summary_changes(
        &self,
        after_cursor: u64,
        limit: u16,
    ) -> Result<SummaryChanges, LedgerError> {
        let connection = self.lock()?;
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
            .query_map(params![after_cursor, tail, limit], |row| {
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
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(&format!(
                "{COLUMNS} WHERE conversation_id = ?1 AND cursor > ?2 ORDER BY cursor ASC LIMIT ?3"
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![conversation_id.0, after_cursor, i64::from(limit) + 1],
                event,
            )
            .map_err(storage_error)?;
        let mut events = rows.collect::<Result<Vec<_>, _>>().map_err(storage_error)?;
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
        let connection = self.lock()?;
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

fn latest(
    connection: &Connection,
    conversation_id: &AgentChatConversationId,
    kind: &str,
    through_cursor: u64,
    limit: u16,
) -> Result<(Vec<AgentChatProjectionEvent>, bool), LedgerError> {
    let mut statement = connection
        .prepare_cached(LATEST_CHUNK)
        .map_err(storage_error)?;
    let mut settled = HashSet::new();
    let mut window = Vec::new();
    let mut bytes = 0_usize;
    let mut before = through_cursor.saturating_add(1);
    loop {
        let mut chunk = statement
            .query_map(
                params![conversation_id.0, kind, before, LATEST_CHUNK_ROWS],
                event,
            )
            .map_err(storage_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let Some(oldest) = chunk.last().map(|event| event.cursor) else {
            return attached(connection, window, false);
        };
        before = oldest;
        let exhausted = chunk.len() < LATEST_CHUNK_ROWS;
        super::historical_tool_output::project(connection, &mut chunk)?;
        for event in chunk {
            if event.kind != kind || (kind == "transcript" && superseded(&event, &mut settled)) {
                continue;
            }
            bytes = bytes.saturating_add(super::page_budget::projection_bytes(&event));
            if window.len() == usize::from(limit)
                || (!window.is_empty() && bytes > gent_types::MAX_PAGE_BYTES)
            {
                return attached(connection, window, true);
            }
            window.push(event);
        }
        if exhausted {
            return attached(connection, window, false);
        }
    }
}

fn attached(
    connection: &Connection,
    mut window: Vec<AgentChatProjectionEvent>,
    truncated: bool,
) -> Result<(Vec<AgentChatProjectionEvent>, bool), LedgerError> {
    window.reverse();
    super::transcript_attachments::attach_to_projection(connection, &mut window)?;
    Ok((window, truncated))
}

fn superseded(event: &AgentChatProjectionEvent, settled: &mut HashSet<(String, String)>) -> bool {
    let text = |field: &str| {
        event
            .payload
            .get(field)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let identity = (text("turnId"), text("kind"));
    let partial = event
        .payload
        .get("isPartial")
        .is_some_and(|value| value.as_bool() == Some(true) || value.as_i64() == Some(1));
    if partial {
        return settled.contains(&identity);
    }
    settled.insert(identity);
    false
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
