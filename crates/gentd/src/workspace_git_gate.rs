use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use gent_git::Repository;
use gent_types::{WorkspaceGitFailure, WorkspaceGitStatus};
use tokio::sync::watch;

#[path = "single_flight.rs"]
mod single_flight;
use single_flight::SingleFlight;

type StatusRead = Result<WorkspaceGitStatus, WorkspaceGitFailure>;

#[derive(Debug)]
pub(crate) struct RepositoryGate {
    mutations: Mutex<()>,
    transfers: Mutex<()>,
    pull_requests: Mutex<()>,
    generation: watch::Sender<u64>,
}

impl RepositoryGate {
    pub(crate) fn mutate<T>(&self, work: impl FnOnce() -> T) -> T {
        let _serial = self
            .mutations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let outcome = work();
        self.generation.send_modify(|generation| *generation += 1);
        outcome
    }

    pub(crate) fn transfer<T>(&self, work: impl FnOnce() -> T) -> T {
        let _serial = self
            .transfers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let outcome = work();
        self.generation.send_modify(|generation| *generation += 1);
        outcome
    }

    pub(crate) fn pull_request<T>(&self, work: impl FnOnce() -> T) -> T {
        let _serial = self
            .pull_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        work()
    }

    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    pub(crate) fn generation(&self) -> u64 {
        *self.generation.borrow()
    }
}

pub(crate) fn gate(root: &Path) -> Arc<RepositoryGate> {
    static GATES: LazyLock<Mutex<HashMap<PathBuf, Arc<RepositoryGate>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut gates = GATES.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(gates.entry(root.to_path_buf()).or_insert_with(|| {
        Arc::new(RepositoryGate {
            mutations: Mutex::new(()),
            transfers: Mutex::new(()),
            pull_requests: Mutex::new(()),
            generation: watch::channel(0).0,
        })
    }))
}

pub(crate) fn status(repository: &Repository) -> StatusRead {
    coalesced(repository.root(), || gent_git::status(repository))
}

fn coalesced(root: &Path, read: impl FnOnce() -> StatusRead) -> StatusRead {
    static STATUS: LazyLock<SingleFlight<StatusRead>> = LazyLock::new(SingleFlight::new);
    let generation = gate(root).generation();
    STATUS.run(&format!("{}\0{generation}", root.display()), read)
}

pub(crate) fn status_of(
    directory: &Path,
) -> Result<Option<WorkspaceGitStatus>, WorkspaceGitFailure> {
    Repository::open(directory)?
        .map(|repository| status(&repository))
        .transpose()
}

#[cfg(test)]
#[path = "workspace_git_gate_tests.rs"]
mod tests;

#[path = "worktree_occupancy.rs"]
pub(crate) mod occupancy;
