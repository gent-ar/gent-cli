use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Instant,
};

use rusqlite::Connection;
use tokio::sync::watch;

const COMMITTED: &str = "SELECT (SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events), epoch FROM host_state WHERE singleton = 1";
const EPOCH: &str = "SELECT epoch FROM host_state WHERE singleton = 1";
const APPENDED: &str = "SELECT cursor, conversation_id, kind = 'summary' FROM agent_chat_projection_events WHERE cursor > ?1 ORDER BY cursor";

#[derive(Clone, Copy, Debug)]
pub enum LedgerWake<'a> {
    Commit,
    Summaries,
    Conversation(&'a str),
}

#[derive(Debug)]
struct Followers {
    seen: u64,
    epoch: u64,
    summaries: watch::Sender<u64>,
    conversations: HashMap<String, watch::Sender<u64>>,
}

impl Followers {
    fn wake(&mut self, connection: &Connection) -> rusqlite::Result<()> {
        let epoch: u64 = connection
            .prepare_cached(EPOCH)?
            .query_row([], |row| row.get(0))?;
        if epoch != self.epoch {
            self.epoch = epoch;
            for follower in self.conversations.values().chain([&self.summaries]) {
                follower.send_replace(self.seen);
            }
        }
        let mut appended = connection.prepare_cached(APPENDED)?;
        let mut rows = appended.query([self.seen])?;
        while let Some(row) = rows.next()? {
            let conversation_id: String = row.get(1)?;
            let summary: bool = row.get(2)?;
            self.seen = row.get(0)?;
            if let Some(follower) = self.conversations.get(&conversation_id) {
                follower.send_replace(self.seen);
            }
            if summary {
                self.summaries.send_replace(self.seen);
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Commits {
    followers: Mutex<Followers>,
    watch: watch::Sender<u64>,
    count: Mutex<u64>,
    committed: Condvar,
}

#[derive(Clone, Debug)]
pub(super) struct CommitNotifier(Arc<Commits>);

impl CommitNotifier {
    pub(super) fn new(connection: &Connection) -> rusqlite::Result<Self> {
        let (seen, epoch) =
            connection.query_row(COMMITTED, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Self(Arc::new(Commits {
            followers: Mutex::new(Followers {
                seen,
                epoch,
                summaries: watch::channel(0).0,
                conversations: HashMap::new(),
            }),
            watch: watch::channel(0).0,
            count: Mutex::new(0),
            committed: Condvar::new(),
        })))
    }

    pub(super) fn subscribe(&self, on: LedgerWake<'_>) -> watch::Receiver<u64> {
        match on {
            LedgerWake::Commit => self.0.watch.subscribe(),
            LedgerWake::Summaries => self.followers().summaries.subscribe(),
            LedgerWake::Conversation(conversation_id) => {
                let mut followers = self.followers();
                followers
                    .conversations
                    .retain(|_, follower| follower.receiver_count() > 0);
                followers
                    .conversations
                    .entry(conversation_id.to_owned())
                    .or_insert_with(|| watch::channel(0).0)
                    .subscribe()
            }
        }
    }

    fn followers(&self) -> MutexGuard<'_, Followers> {
        self.0
            .followers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn count(&self) -> u64 {
        *self
            .0
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn wait_past(&self, seen: &mut u64, deadline: Instant) -> bool {
        let mut count = self
            .0
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *count == *seen {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            count = self
                .0
                .committed
                .wait_timeout(count, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        *seen = *count;
        true
    }

    fn notify(&self, connection: &Connection) {
        if let Err(error) = self.followers().wake(connection) {
            eprintln!("ledger followers wake with the next write: {error}");
        }
        let mut count = self
            .0
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *count += 1;
        self.0.watch.send_replace(*count);
        self.0.committed.notify_all();
    }

    pub(super) fn guard<'a>(&'a self, connection: MutexGuard<'a, Connection>) -> LedgerGuard<'a> {
        LedgerGuard {
            changes: connection.total_changes(),
            connection,
            commits: self,
        }
    }
}

pub(crate) struct LedgerGuard<'a> {
    connection: MutexGuard<'a, Connection>,
    changes: u64,
    commits: &'a CommitNotifier,
}

impl Deref for LedgerGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.connection
    }
}

impl DerefMut for LedgerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}

impl Drop for LedgerGuard<'_> {
    fn drop(&mut self) {
        if self.connection.total_changes() != self.changes {
            self.commits.notify(&self.connection);
        }
    }
}

#[cfg(test)]
#[path = "commit_notifier_tests.rs"]
mod tests;
