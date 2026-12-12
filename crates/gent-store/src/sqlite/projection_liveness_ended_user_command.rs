use gent_ports::LedgerError;
use gent_types::{EndedItem, WorkPhase};
use rusqlite::{OptionalExtension, params};

use super::super::super::queries::storage_error;
use super::super::page::Opened;
use super::{Ends, decode};

const USER_COMMAND_LATEST: &str = "SELECT cursor, json_extract(payload, '$.phase') FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.type') = 'userCommand' AND json_extract(payload, '$.commandId') = ?2 ORDER BY cursor DESC LIMIT 1";

impl Ends<'_> {
    pub(super) fn user_command(
        &self,
        command_id: &str,
        opened: &Opened,
    ) -> Result<Option<EndedItem>, LedgerError> {
        let Some((cursor, phase)) = self
            .connection
            .query_row(
                USER_COMMAND_LATEST,
                params![self.conversation_id, command_id],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(None);
        };
        let phase: WorkPhase = decode(&phase)?;
        let (phase, end_cursor) = if phase.is_live() {
            if !self.stale(cursor) {
                return Ok(None);
            }
            (WorkPhase::Interrupted, None)
        } else {
            match self.after_page(cursor)? {
                Some(end_cursor) => (phase, Some(end_cursor)),
                None => return Ok(None),
            }
        };
        Ok(Some(EndedItem::Command {
            run_id: opened.run_id.clone(),
            turn_id: None,
            command_id: command_id.into(),
            phase,
            end_cursor,
        }))
    }
}
