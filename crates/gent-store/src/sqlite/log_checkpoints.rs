use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::JoinHandle,
};

use gent_ports::LedgerError;
use rusqlite::Connection;

use super::storage_error;

pub(super) const WRITES_PER_CHECKPOINT: u64 = 64;

#[derive(Debug)]
pub(super) struct LogCheckpoints {
    writes: AtomicU64,
    due: Option<SyncSender<()>>,
    copying: Option<JoinHandle<()>>,
}

impl LogCheckpoints {
    pub(super) fn start(path: &Path) -> Result<Self, LedgerError> {
        let connection = Connection::open(path).map_err(storage_error)?;
        let (due, requests) = sync_channel(1);
        let copying = std::thread::Builder::new()
            .name("ledger-checkpoints".into())
            .spawn(move || copy_the_log(&connection, &requests))
            .map_err(storage_error)?;
        Ok(Self {
            writes: AtomicU64::new(0),
            due: Some(due),
            copying: Some(copying),
        })
    }

    pub(super) fn count_a_write(&self) {
        let writes = self.writes.fetch_add(1, Ordering::Relaxed) + 1;
        if writes.is_multiple_of(WRITES_PER_CHECKPOINT)
            && let Some(due) = &self.due
        {
            let _ = due.try_send(());
        }
    }
}

impl Drop for LogCheckpoints {
    fn drop(&mut self) {
        self.due.take();
        if let Some(copying) = self.copying.take() {
            let _ = copying.join();
        }
    }
}

fn copy_the_log(connection: &Connection, requests: &Receiver<()>) {
    for () in requests {
        if let Err(error) = connection.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())) {
            eprintln!("the ledger log is copied with a later write: {error}");
        }
    }
}
