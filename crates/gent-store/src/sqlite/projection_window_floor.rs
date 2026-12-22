use gent_ports::LedgerError;
use gent_types::{MAX_PROJECTION_WINDOW_BYTES, MAX_PROJECTION_WINDOW_EVENTS};
use rusqlite::{Connection, params};

use super::{WINDOW_BUDGET, storage_error};

pub(super) fn window_floor(
    connection: &Connection,
    conversation_id: &str,
    before: i64,
) -> Result<u64, LedgerError> {
    let mut statement = connection
        .prepare_cached(WINDOW_BUDGET)
        .map_err(storage_error)?;
    let mut rows = statement
        .query(params![
            conversation_id,
            before,
            MAX_PROJECTION_WINDOW_EVENTS
        ])
        .map_err(storage_error)?;
    let mut floor = u64::try_from(before).unwrap_or(u64::MAX);
    let (mut events, mut bytes) = (0, 0);
    while let Some(row) = rows.next().map_err(storage_error)? {
        bytes += row.get::<_, u64>(1).map_err(storage_error)?;
        if bytes > MAX_PROJECTION_WINDOW_BYTES {
            return Ok(floor);
        }
        floor = row.get(0).map_err(storage_error)?;
        events += 1;
    }
    Ok(if events < MAX_PROJECTION_WINDOW_EVENTS {
        0
    } else {
        floor
    })
}
