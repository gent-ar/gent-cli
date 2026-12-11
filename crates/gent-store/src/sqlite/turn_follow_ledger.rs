//! `SQLite` read-only implementation for exact durable turn following.

use gent_ports::{LedgerError, TurnFollowPage, TurnFollowReader};
use gent_types::HostEpoch;
use rusqlite::{OptionalExtension, params};

use super::{
    SqliteLedger,
    queries::{host_ingress, storage_error},
};

const MAX_PAGE_LIMIT: u16 = 100;

impl TurnFollowReader for SqliteLedger {
    fn turn_follow_host_epoch(&self) -> Result<HostEpoch, LedgerError> {
        Ok(host_ingress(&*self.lock()?)?.epoch)
    }

    fn turn_follow_page(
        &self,
        conversation_id: &str,
        run_id: &str,
        turn_id: &str,
        after_cursor: u64,
        limit: u16,
    ) -> Result<TurnFollowPage, LedgerError> {
        if limit == 0 || limit > MAX_PAGE_LIMIT {
            return Err(LedgerError::Invariant(
                "turn follow page limit is invalid".into(),
            ));
        }
        let after = i64::try_from(after_cursor)
            .map_err(|_| LedgerError::Invariant("transcript cursor exceeds SQLite range".into()))?;
        let connection = self.lock()?;
        let turn = connection
            .query_row(
                &format!(
                    "{} WHERE t.conversation_id = ?1 AND t.run_id = ?2 AND t.turn_id = ?3",
                    super::conversations::turn_select("t")
                ),
                params![conversation_id, run_id, turn_id],
                super::conversations::decode_turn,
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| LedgerError::Invariant("turn follow hierarchy is unknown".into()))?;
        let mut statement = connection
            .prepare(
                "SELECT cursor, event_id, turn_id, run_id, kind, text, is_partial, origin_json, recorded_at_unix_ms FROM agent_chat_transcript_events WHERE conversation_id = ?1 AND run_id = ?2 AND turn_id = ?3 AND cursor > ?4 ORDER BY cursor ASC LIMIT ?5",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![
                    conversation_id,
                    run_id,
                    turn_id,
                    after,
                    i64::from(limit) + 1
                ],
                super::transcript_ledger::decode_event,
            )
            .map_err(storage_error)?;
        let mut events = rows.collect::<Result<Vec<_>, _>>().map_err(storage_error)?;
        let mut has_next = events.len() > usize::from(limit);
        events.truncate(usize::from(limit));
        has_next |= super::page_budget::truncate(&mut events, |event| event.text.len());
        super::transcript_attachments::attach_to_events(&connection, &mut events)?;
        Ok(TurnFollowPage {
            turn,
            next_after_cursor: has_next
                .then(|| events.last().map_or(after_cursor, |event| event.cursor)),
            events,
        })
    }
}
