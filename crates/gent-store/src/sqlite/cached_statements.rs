use gent_ports::LedgerError;
use rusqlite::{Connection, OptionalExtension, Params, Row};

use super::connection::storage_error;

pub(super) const CACHED_STATEMENTS: usize = 96;

pub(super) fn first_row<T>(
    connection: &Connection,
    query: &str,
    values: impl Params,
    read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>, LedgerError> {
    connection
        .prepare_cached(query)
        .map_err(storage_error)?
        .query_row(values, read)
        .optional()
        .map_err(storage_error)
}

pub(super) fn execute(
    connection: &Connection,
    query: &str,
    values: impl Params,
) -> Result<usize, LedgerError> {
    connection
        .prepare_cached(query)
        .map_err(storage_error)?
        .execute(values)
        .map_err(storage_error)
}

#[cfg(test)]
#[path = "cached_statements_tests.rs"]
mod tests;
