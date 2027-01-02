use std::{path::Path, sync::Arc, sync::Mutex, time::Duration};

use rusqlite::{Connection, TransactionBehavior};

use super::{
    LedgerError, SqliteLedger,
    cached_statements::CACHED_STATEMENTS,
    commit_notifier::{CommitNotifier, LedgerGuard, LedgerWake},
    fresh_schema,
    ledger_reader::{LedgerSnapshot, ReaderPool, open_reader},
};

pub(super) fn storage_error(error: impl std::fmt::Display + 'static) -> LedgerError {
    let code = (&error as &dyn std::any::Any)
        .downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code);
    match code {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            LedgerError::Busy(error.to_string())
        }
        Some(rusqlite::ErrorCode::DiskFull) => LedgerError::storage_full(),
        _ => LedgerError::Storage(error.to_string()),
    }
}

pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(3);

impl SqliteLedger {
    pub fn read_host_state(
        path: impl AsRef<Path>,
    ) -> Result<Option<gent_ports::HostIngress>, LedgerError> {
        let path = path.as_ref();
        if !path.try_exists().map_err(storage_error)? {
            return Ok(None);
        }
        let connection = open_reader(path)?;
        super::queries::host_ingress(&connection).map(Some)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, LedgerError> {
        let path = path.as_ref();
        let connection = Connection::open(path).map_err(storage_error)?;
        let on_disk = connection.path().is_some_and(|path| !path.is_empty());
        let mut ledger = Self::from_connection(connection)?;
        if on_disk {
            ledger
                .lock()?
                .pragma_update(None, "wal_autocheckpoint", 0)
                .map_err(storage_error)?;
            ledger.readers = Some(ReaderPool::open(path)?);
        }
        Ok(ledger)
    }

    pub fn in_memory() -> Result<Self, LedgerError> {
        Self::from_connection(Connection::open_in_memory().map_err(storage_error)?)
    }

    fn from_connection(mut connection: Connection) -> Result<Self, LedgerError> {
        connection
            .busy_timeout(WRITE_TIMEOUT)
            .map_err(storage_error)?;
        connection
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(storage_error)?;
        connection.set_prepared_statement_cache_capacity(CACHED_STATEMENTS);
        connection.set_transaction_behavior(TransactionBehavior::Immediate);
        fresh_schema::apply(&mut connection)?;
        let commits = CommitNotifier::new(&connection).map_err(storage_error)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            readers: None,
            commits,
        })
    }

    pub fn stop_writing(&self) -> Result<(), LedgerError> {
        if let Some(readers) = &self.readers {
            *self
                .connection
                .lock()
                .map_err(|error| LedgerError::Storage(error.to_string()))? = readers.open_one()?;
        }
        Ok(())
    }

    pub fn commits(&self) -> tokio::sync::watch::Receiver<u64> {
        self.wakes(LedgerWake::Commit)
    }

    pub fn wakes(&self, on: LedgerWake<'_>) -> tokio::sync::watch::Receiver<u64> {
        self.commits.subscribe(on)
    }

    #[must_use]
    pub fn commit_count(&self) -> u64 {
        self.commits.count()
    }

    pub fn wait_for_commit(&self, seen: &mut u64, deadline: std::time::Instant) -> bool {
        self.commits.wait_past(seen, deadline)
    }

    pub(super) fn read(&self) -> Result<LedgerSnapshot<'_>, LedgerError> {
        match self.readers.as_ref().map(ReaderPool::snapshot) {
            Some(Ok(snapshot)) => Ok(snapshot),
            Some(Err(_)) | None => LedgerSnapshot::on_writer(
                self.connection
                    .lock()
                    .map_err(|error| LedgerError::Storage(error.to_string()))?,
            ),
        }
    }

    pub(super) fn lock(&self) -> Result<LedgerGuard<'_>, LedgerError> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| LedgerError::Storage(error.to_string()))?;
        if let Some(readers) = &self.readers {
            readers.bound_log(&connection)?;
        }
        Ok(self.commits.guard(connection))
    }
}

pub(super) fn synced_by_the_next_commit<T>(
    connection: &mut Connection,
    write: impl FnOnce(&mut Connection) -> Result<T, LedgerError>,
) -> Result<T, LedgerError> {
    connection
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(storage_error)?;
    let written = write(connection);
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(storage_error)?;
    written
}

#[cfg(test)]
mod runtime_owner_reads {
    use super::*;
    use gent_ports::Ledger;

    #[test]
    fn offline_owner_read_neither_creates_nor_migrates_a_ledger() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing.db");
        assert!(SqliteLedger::read_host_state(&missing).unwrap().is_none());
        assert!(!missing.exists());
        let unrelated = root.path().join("unrelated.db");
        let connection = Connection::open(&unrelated).unwrap();
        connection
            .execute_batch("CREATE TABLE unrelated(value TEXT)")
            .unwrap();
        drop(connection);
        assert!(SqliteLedger::read_host_state(&unrelated).is_err());
        let connection = Connection::open(&unrelated).unwrap();
        let count: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='gent_schema'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_write_blocked_by_another_connection_is_busy_not_storage_failure() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gent.db");
        let ledger = SqliteLedger::open(&path).unwrap();
        let holder = Connection::open(&path).unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let error = ledger.close_ingress(gent_types::HostEpoch(1)).unwrap_err();
        assert!(matches!(error, LedgerError::Busy(_)), "{error:?}");
        holder.execute_batch("ROLLBACK").unwrap();
        ledger.close_ingress(gent_types::HostEpoch(1)).unwrap();
    }

    #[test]
    fn closing_and_fencing_wait_for_a_write_of_another_connection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gent.db");
        let ledger = SqliteLedger::open(&path).unwrap();
        let epoch = gent_types::HostEpoch(1);
        let steps: [&dyn Fn() -> Result<gent_ports::HostIngress, LedgerError>; 2] =
            [&|| ledger.close_ingress(epoch), &|| {
                ledger.fence_and_open(epoch)
            }];
        for step in steps {
            let other = Connection::open(&path).unwrap();
            other
                .execute_batch("BEGIN IMMEDIATE; UPDATE host_state SET ingress = ingress")
                .unwrap();
            let writer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                other.execute_batch("COMMIT").unwrap();
            });
            step().unwrap();
            writer.join().unwrap();
        }
    }

    #[test]
    fn a_ledger_that_stopped_writing_still_reads_and_leaves_the_file_to_its_successor() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gent.db");
        let stopped = SqliteLedger::open(&path).unwrap();
        let background = stopped.clone();
        let epoch = gent_types::HostEpoch(1);
        stopped.stop_writing().unwrap();
        assert!(background.close_ingress(epoch).is_err());
        let successor = SqliteLedger::open(&path).unwrap();
        successor.close_ingress(epoch).unwrap();
        let fenced = successor.fence_and_open(epoch).unwrap();
        assert_eq!(background.host_ingress().unwrap(), fenced);
    }

    #[test]
    fn disk_full_rolls_back_the_write_and_the_same_ledger_can_recover() {
        let root = tempfile::tempdir().unwrap();
        let ledger = SqliteLedger::open(root.path().join("gent.db")).unwrap();
        let run = |id: String| gent_ports::RunRecord {
            run_id: id,
            parent_run_id: None,
            provider: "codex".into(),
        };
        let existing = run("existing-conversation".into());
        ledger.create_run(&existing).unwrap();
        let pending = run("new-conversation".repeat(4096));
        let epoch = ledger.host_ingress().unwrap();
        let page_count: u64 = ledger
            .lock()
            .unwrap()
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .unwrap();
        ledger
            .lock()
            .unwrap()
            .pragma_update(None, "max_page_count", page_count)
            .unwrap();

        assert!(ledger.create_run(&pending).unwrap_err().is_storage_full());
        assert_eq!(ledger.find_run(&pending.run_id).unwrap(), None);
        assert_eq!(ledger.find_run(&existing.run_id).unwrap(), Some(existing));
        assert_eq!(ledger.host_ingress().unwrap(), epoch);

        ledger
            .lock()
            .unwrap()
            .pragma_update(None, "max_page_count", page_count + 256)
            .unwrap();
        ledger.create_run(&pending).unwrap();
        assert_eq!(ledger.find_run(&pending.run_id).unwrap(), Some(pending));
        assert_eq!(ledger.host_ingress().unwrap(), epoch);
    }

    #[test]
    fn offline_owner_read_observes_the_latest_fence_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gent.db");
        let ledger = SqliteLedger::open(&path).unwrap();
        ledger.close_ingress(gent_types::HostEpoch(1)).unwrap();
        let expected = ledger.host_ingress().unwrap();
        assert_eq!(
            SqliteLedger::read_host_state(&path).unwrap(),
            Some(expected)
        );
        assert_eq!(ledger.host_ingress().unwrap(), expected);
    }

    #[test]
    fn host_status_can_read_the_committed_epoch_while_the_writer_is_locked() {
        let root = tempfile::tempdir().unwrap();
        let ledger = SqliteLedger::open(root.path().join("gent.db")).unwrap();
        let before = ledger.host_ingress().unwrap();
        let writer = ledger.lock().unwrap();
        let status_reader = ledger.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || send.send(status_reader.host_ingress()));
        let observed = receive.recv_timeout(Duration::from_secs(2));
        drop(writer);
        reader.join().unwrap().unwrap();
        assert_eq!(observed.unwrap().unwrap(), before);
        ledger.close_ingress(before.epoch).unwrap();
        assert_eq!(
            ledger.host_ingress().unwrap().mode,
            gent_ports::IngressMode::Closed
        );
    }
}
