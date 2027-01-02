use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use gent_ports::LedgerError;
use rusqlite::{Connection, OpenFlags};

use super::{
    cached_statements::CACHED_STATEMENTS, connection::WRITE_TIMEOUT, queries::storage_error,
};

#[path = "log_checkpoints.rs"]
mod log_checkpoints;
use log_checkpoints::LogCheckpoints;

const IDLE_READERS: usize = 8;
const LOG_LIMIT: u64 = if cfg!(test) { 8_000_000 } else { 256_000_000 };
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const LOG_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug)]
struct Readers {
    path: PathBuf,
    log: PathBuf,
    idle: Mutex<Vec<Connection>>,
    checkpoints: LogCheckpoints,
}

#[derive(Clone, Debug)]
pub(super) struct ReaderPool(Arc<Readers>);

impl ReaderPool {
    pub(super) fn open(path: &Path) -> Result<Self, LedgerError> {
        let mut log = path.as_os_str().to_owned();
        log.push("-wal");
        Ok(Self(Arc::new(Readers {
            path: path.to_owned(),
            log: log.into(),
            idle: Mutex::new(vec![open_reader(path)?]),
            checkpoints: LogCheckpoints::start(path)?,
        })))
    }

    pub(super) fn snapshot(&self) -> Result<LedgerSnapshot<'_>, LedgerError> {
        let idle = self.idle().pop();
        let connection = match idle {
            Some(connection) => connection,
            None => self.open_one()?,
        };
        connection.execute_batch("BEGIN").map_err(storage_error)?;
        Ok(LedgerSnapshot::Reader {
            connection: Some(connection),
            pool: self,
        })
    }

    pub(super) fn open_one(&self) -> Result<Connection, LedgerError> {
        open_reader(&self.0.path)
    }

    pub(super) fn bound_log(&self, writer: &Connection) -> Result<(), LedgerError> {
        self.0.checkpoints.count_a_write();
        if std::fs::metadata(&self.0.log).map_or(0, |log| log.len()) <= LOG_LIMIT {
            return Ok(());
        }
        writer.busy_timeout(LOG_WAIT).map_err(storage_error)?;
        let bounded = writer.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        writer.busy_timeout(WRITE_TIMEOUT).map_err(storage_error)?;
        bounded.map_err(storage_error)
    }

    fn idle(&self) -> MutexGuard<'_, Vec<Connection>> {
        self.0.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn give_back(&self, connection: Connection) {
        if connection.execute_batch("COMMIT").is_err() {
            return;
        }
        let mut idle = self.idle();
        if idle.len() < IDLE_READERS {
            idle.push(connection);
        }
    }
}

pub(super) enum LedgerSnapshot<'a> {
    Reader {
        connection: Option<Connection>,
        pool: &'a ReaderPool,
    },
    Writer(MutexGuard<'a, Connection>),
}

impl<'a> LedgerSnapshot<'a> {
    pub(super) fn on_writer(connection: MutexGuard<'a, Connection>) -> Result<Self, LedgerError> {
        query_only(&connection, true)?;
        Ok(Self::Writer(connection))
    }
}

impl Deref for LedgerSnapshot<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match self {
            Self::Reader { connection, .. } => connection
                .as_ref()
                .expect("a snapshot keeps its connection until it is dropped"),
            Self::Writer(connection) => connection,
        }
    }
}

impl Drop for LedgerSnapshot<'_> {
    fn drop(&mut self) {
        match self {
            Self::Reader { connection, pool } => {
                if let Some(connection) = connection.take() {
                    pool.give_back(connection);
                }
            }
            Self::Writer(connection) => {
                query_only(connection, false).expect("the ledger accepts writes again");
            }
        }
    }
}

fn query_only(connection: &Connection, enabled: bool) -> Result<(), LedgerError> {
    connection
        .pragma_update(None, "query_only", enabled)
        .map_err(storage_error)
}

pub(super) fn open_reader(path: &Path) -> Result<Connection, LedgerError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(storage_error)?;
    connection
        .busy_timeout(READ_TIMEOUT)
        .map_err(storage_error)?;
    connection.set_prepared_statement_cache_capacity(CACHED_STATEMENTS);
    Ok(connection)
}

#[cfg(test)]
#[path = "ledger_reader_tests.rs"]
mod tests;
