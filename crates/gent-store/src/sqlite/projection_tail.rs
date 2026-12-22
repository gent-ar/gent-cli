use std::collections::{HashSet, VecDeque};

use gent_ports::LedgerError;
use gent_types::{AgentChatConversationId, AgentChatProjectionEvent};
use rusqlite::{CachedStatement, Connection, Row, params};

use super::super::{
    hidden_turns::{self, HiddenTurns},
    historical_tool_output, page_budget,
    queries::storage_error,
    transcript_attachments,
};
use super::event;

const LATEST_CHUNK_ROWS: usize = 256;
const MAX_LATEST_SCAN_ROWS: usize = 16 * LATEST_CHUNK_ROWS;
pub(super) const LATEST_CHUNK: &str = "SELECT cursor, source_event_id, kind, payload, kind <> 'lifecycle' OR json_extract(payload, '$.lifecycle.event.type') IS 'toolOutputDelta' FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = ?2 AND cursor < ?3 ORDER BY cursor DESC LIMIT ?4";

type Scanned = (u64, Option<AgentChatProjectionEvent>);

struct Stream {
    kind: &'static str,
    before: u64,
    rows: VecDeque<Scanned>,
    exhausted: bool,
}

impl Stream {
    fn fill(
        &mut self,
        statement: &mut CachedStatement<'_>,
        conversation_id: &AgentChatConversationId,
    ) -> Result<usize, LedgerError> {
        self.rows = statement
            .query_map(
                params![conversation_id.0, self.kind, self.before, LATEST_CHUNK_ROWS],
                scanned,
            )
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)?;
        self.exhausted = self.rows.len() < LATEST_CHUNK_ROWS;
        if let Some((cursor, _)) = self.rows.back() {
            self.before = *cursor;
        }
        Ok(self.rows.len())
    }

    fn resume_below(&mut self, cursor: u64) -> usize {
        let held = self.rows.len();
        self.rows.retain(|(row, _)| *row < cursor);
        if self.rows.is_empty() {
            self.before = self.before.min(cursor);
        }
        held - self.rows.len()
    }
}

pub(super) fn latest(
    connection: &Connection,
    conversation_id: &AgentChatConversationId,
    kind: &'static str,
    through_cursor: u64,
    limit: u16,
) -> Result<(Vec<AgentChatProjectionEvent>, bool), LedgerError> {
    let mut statement = connection
        .prepare_cached(LATEST_CHUNK)
        .map_err(storage_error)?;
    let kinds: &[&'static str] = match kind {
        "activity" => &["activity", "lifecycle"],
        _ => std::slice::from_ref(&kind),
    };
    let mut streams = kinds
        .iter()
        .map(|kind| Stream {
            kind,
            before: through_cursor.saturating_add(1),
            rows: VecDeque::new(),
            exhausted: false,
        })
        .collect::<Vec<_>>();
    let hidden = HiddenTurns::load(connection, &conversation_id.0)?;
    let mut settled = HashSet::new();
    let mut window = Vec::new();
    let (mut bytes, mut scanned) = (0_usize, 0_usize);
    loop {
        for stream in &mut streams {
            if stream.rows.is_empty() && !stream.exhausted {
                if scanned >= MAX_LATEST_SCAN_ROWS {
                    return attached(connection, window, true);
                }
                scanned += stream.fill(&mut statement, conversation_id)?;
            }
        }
        let Some(stream) = streams
            .iter_mut()
            .filter(|stream| !stream.rows.is_empty())
            .max_by_key(|stream| stream.rows.front().map(|(cursor, _)| *cursor))
        else {
            return attached(connection, window, false);
        };
        let Some(mut event) = stream.rows.pop_front().and_then(|(_, event)| event) else {
            continue;
        };
        if !hidden.shows(&event) {
            let below =
                hidden_turns::visible_below(connection, &conversation_id.0, kind, event.cursor)?;
            for stream in &mut streams {
                scanned -= stream.resume_below(below);
            }
            continue;
        }
        historical_tool_output::project(connection, std::slice::from_mut(&mut event))?;
        if event.kind != kind || (kind == "transcript" && superseded(&event, &mut settled)) {
            continue;
        }
        bytes = bytes.saturating_add(page_budget::projection_bytes(&event));
        if window.len() == usize::from(limit)
            || (!window.is_empty() && bytes > gent_types::MAX_PAGE_BYTES)
        {
            return attached(connection, window, true);
        }
        window.push(event);
    }
}

fn scanned(row: &Row<'_>) -> rusqlite::Result<Scanned> {
    Ok((
        row.get(0)?,
        row.get::<_, bool>(4)?.then(|| event(row)).transpose()?,
    ))
}

fn attached(
    connection: &Connection,
    mut window: Vec<AgentChatProjectionEvent>,
    truncated: bool,
) -> Result<(Vec<AgentChatProjectionEvent>, bool), LedgerError> {
    window.reverse();
    transcript_attachments::attach_to_projection(connection, &mut window)?;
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

#[cfg(test)]
#[path = "projection_tail_cost_tests.rs"]
mod cost_tests;

#[cfg(test)]
#[path = "projection_tail_restored_tests.rs"]
mod restored_tests;
