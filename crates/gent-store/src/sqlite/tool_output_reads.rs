use std::collections::BTreeMap;

use gent_ports::LedgerError;
use rusqlite::params;

use super::{SqliteLedger, queries::storage_error};

pub(super) const STREAMED_TOTALS: &str = "SELECT json_extract(payload, '$.activity.toolUseId'), SUM(length(CAST(json_extract(payload, '$.activity.text') AS BLOB))) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'toolOutput' AND cursor > ?2 AND cursor <= ?3 AND json_extract(payload, '$.activity.isPartial') AND json_extract(payload, '$.activity.sourceLifecycleEventId') IS NULL GROUP BY 1";
pub(super) const OUTPUT_FACTS: &str = "SELECT run_id, cursor, json_extract(payload, '$.isPartial'), length(CAST(json_extract(payload, '$.text') AS BLOB)) FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.type') = 'toolOutput' AND json_extract(payload, '$.toolUseId') = ?2 ORDER BY cursor";
const OUTPUT_TEXT: &str = "SELECT json_extract(payload, '$.text') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND cursor = ?3";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolOutputSlice {
    pub offset: u64,
    pub text: String,
    pub total_bytes: u64,
    pub next_offset: Option<u64>,
}

struct Piece {
    run_id: String,
    cursor: u64,
    start: u64,
    len: u64,
}

impl SqliteLedger {
    pub fn streamed_output_totals(
        &self,
        conversation_id: &str,
        after_cursor: u64,
        through_cursor: u64,
    ) -> Result<BTreeMap<String, u64>, LedgerError> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare_cached(STREAMED_TOTALS)
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![conversation_id, after_cursor, through_cursor],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)),
            )
            .map_err(storage_error)?;
        rows.collect::<Result<_, _>>().map_err(storage_error)
    }

    pub fn tool_output_slice(
        &self,
        conversation_id: &str,
        tool_use_id: &str,
        offset: u64,
        limit: u64,
    ) -> Result<ToolOutputSlice, LedgerError> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare_cached(OUTPUT_FACTS)
            .map_err(storage_error)?;
        let facts = statement
            .query_map(params![conversation_id, tool_use_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })
            .map_err(storage_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let streamed = facts.iter().any(|(_, _, partial, _)| *partial);
        let chosen = facts
            .into_iter()
            .filter(|(_, _, partial, _)| *partial == streamed)
            .collect::<Vec<_>>();
        let chosen = if streamed {
            chosen
        } else {
            chosen.into_iter().last().into_iter().collect()
        };
        let mut start = 0;
        let pieces = chosen
            .into_iter()
            .map(|(run_id, cursor, _, len)| {
                let piece = Piece {
                    run_id,
                    cursor,
                    start,
                    len,
                };
                start += len;
                piece
            })
            .collect::<Vec<_>>();
        let total_bytes = start;
        let from = offset.min(total_bytes);
        let until = from.saturating_add(limit).min(total_bytes);
        let mut bytes = Vec::new();
        for piece in pieces
            .iter()
            .filter(|piece| piece.start < until && piece.start + piece.len > from)
        {
            let text: String = connection
                .query_row(
                    OUTPUT_TEXT,
                    params![conversation_id, piece.run_id, piece.cursor],
                    |row| row.get(0),
                )
                .map_err(storage_error)?;
            let skip = usize::try_from(from.saturating_sub(piece.start)).map_err(storage_error)?;
            let take = usize::try_from(until.min(piece.start + piece.len) - piece.start)
                .map_err(storage_error)?;
            bytes.extend_from_slice(&text.as_bytes()[skip..take]);
        }
        let head = bytes
            .iter()
            .take(3)
            .take_while(|byte| (**byte & 0xC0) == 0x80)
            .count();
        let tail = utf8_end(&bytes[head..]);
        let text = String::from_utf8(bytes[head..head + tail].to_vec()).map_err(storage_error)?;
        let offset = from + head as u64;
        let end = offset + tail as u64;
        Ok(ToolOutputSlice {
            offset,
            text,
            total_bytes,
            next_offset: (end < total_bytes).then_some(end),
        })
    }
}

fn utf8_end(bytes: &[u8]) -> usize {
    (bytes.len().saturating_sub(3)..=bytes.len())
        .rev()
        .find(|end| std::str::from_utf8(&bytes[..*end]).is_ok())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "tool_output_reads_tests.rs"]
mod tests;
