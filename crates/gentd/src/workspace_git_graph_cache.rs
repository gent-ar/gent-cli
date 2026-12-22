use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use gent_git::{GraphRead, Repository};
use gent_types::{
    WorkspaceGitFailure, WorkspaceGitGraphRefs as Refs, WorkspaceGitOperation as Operation,
    WorkspaceGitResult,
};

use crate::workspace_git_gate;

pub(crate) const PREFETCH_PAGE: u32 = 200;
const REPOSITORY_ROWS: usize = 4_000;
const TOTAL_ROWS: usize = 16_000;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    root: PathBuf,
    refs_version: String,
    limit: u32,
    cursor: Option<String>,
    refs: String,
    search: Option<String>,
}

#[derive(Debug)]
struct Entry {
    key: Key,
    result: WorkspaceGitResult,
    rows: usize,
    used: u64,
}

#[derive(Clone, Debug)]
struct Observed {
    repository: Repository,
    refs_version: String,
    generation: u64,
}

#[derive(Default)]
struct State {
    followers: HashMap<String, (usize, Option<Observed>)>,
    pages: Vec<Entry>,
    prefetching: HashSet<(PathBuf, String)>,
    clock: u64,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Registration {
    directory: String,
}

impl Registration {
    pub(crate) fn new(directory: &str) -> Self {
        state().followers.entry(directory.to_owned()).or_default().0 += 1;
        Self {
            directory: directory.to_owned(),
        }
    }

    pub(crate) fn observe(
        &self,
        repository: Option<&Repository>,
        refs_version: Option<&str>,
        generation: u64,
    ) {
        let observed = repository
            .zip(refs_version)
            .map(|(repository, refs_version)| Observed {
                repository: repository.clone(),
                refs_version: refs_version.to_owned(),
                generation,
            });
        let changed = {
            let mut state = state();
            let Some((_, current)) = state.followers.get_mut(&self.directory) else {
                return;
            };
            let changed = observed.as_ref().is_some_and(|observed| {
                current
                    .as_ref()
                    .is_none_or(|current| current.refs_version != observed.refs_version)
            });
            current.clone_from(&observed);
            if let Some(observed) = observed.as_ref().filter(|_| changed) {
                let root = observed.repository.root().to_path_buf();
                state.pages.retain(|entry| {
                    entry.key.root != root || entry.key.refs_version == observed.refs_version
                });
            }
            changed
        };
        if let Some(observed) = observed.filter(|_| changed) {
            prefetch(&self.directory, &observed);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut state = state();
        let Some((followers, current)) = state.followers.get_mut(&self.directory) else {
            return;
        };
        *followers -= 1;
        if *followers > 0 {
            return;
        }
        let root = current
            .as_ref()
            .map(|current| current.repository.root().to_path_buf());
        state.followers.remove(&self.directory);
        let followed = state
            .followers
            .values()
            .filter_map(|(_, current)| current.as_ref())
            .any(|current| Some(current.repository.root()) == root.as_deref());
        if let Some(root) = root.filter(|_| !followed) {
            state.pages.retain(|entry| entry.key.root != root);
        }
    }
}

fn prefetch(directory: &str, observed: &Observed) {
    let job = (
        observed.repository.root().to_path_buf(),
        observed.refs_version.clone(),
    );
    if !state().prefetching.insert(job.clone()) {
        return;
    }
    let directory = directory.to_owned();
    std::thread::spawn(move || {
        let mut cursor = None;
        for _ in 0..2 {
            let operation = Operation::Graph {
                limit: PREFETCH_PAGE,
                cursor: cursor.take(),
                refs: Refs::default(),
                search: None,
            };
            match read(Path::new(&directory), &operation) {
                Ok(WorkspaceGitResult::Graph {
                    cursor: Some(next), ..
                }) => cursor = Some(next),
                _ => break,
            }
        }
        state().prefetching.remove(&job);
    });
}

pub(crate) fn read(
    directory: &Path,
    operation: &Operation,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    let Operation::Graph {
        limit,
        cursor,
        refs,
        search,
    } = operation
    else {
        return gent_git::execute(directory, operation);
    };
    let (repository, refs_version) = if let Some(observed) = followed(directory) {
        (observed.repository, observed.refs_version)
    } else {
        let repository = Repository::require(directory)?;
        let refs_version = gent_git::refs_version(&repository)?;
        (repository, refs_version)
    };
    let key = Key {
        root: repository.root().to_path_buf(),
        refs_version: refs_version.clone(),
        limit: *limit,
        cursor: cursor.clone(),
        refs: serde_json::to_string(refs).unwrap_or_default(),
        search: search.clone(),
    };
    if let Some(result) = cached(&key) {
        return Ok(result);
    }
    let read = GraphRead {
        limit: *limit,
        cursor: cursor.as_deref(),
        refs,
        search: search.as_deref(),
    };
    let result = gent_git::graph(&repository, &read, Some(refs_version))?;
    store(key, result.clone());
    Ok(result)
}

fn followed(directory: &Path) -> Option<Observed> {
    let observed = state()
        .followers
        .get(directory.to_string_lossy().as_ref())
        .and_then(|(_, current)| current.clone())?;
    (workspace_git_gate::gate(observed.repository.root()).generation() == observed.generation)
        .then_some(observed)
}

fn cached(key: &Key) -> Option<WorkspaceGitResult> {
    let mut state = state();
    state.clock += 1;
    let clock = state.clock;
    let entry = state.pages.iter_mut().find(|entry| entry.key == *key)?;
    entry.used = clock;
    Some(entry.result.clone())
}

fn store(key: Key, result: WorkspaceGitResult) {
    let WorkspaceGitResult::Graph { rows, .. } = &result else {
        return;
    };
    let rows = rows.len();
    let mut state = state();
    state.clock += 1;
    let used = state.clock;
    state.pages.retain(|entry| entry.key != key);
    let root = key.root.clone();
    state.pages.push(Entry {
        key,
        result,
        rows,
        used,
    });
    evict(&mut state.pages, &root);
}

fn evict(pages: &mut Vec<Entry>, root: &Path) {
    let total = |pages: &[Entry], root: Option<&Path>| {
        pages
            .iter()
            .filter(|entry| root.is_none_or(|root| entry.key.root == root))
            .map(|entry| entry.rows)
            .sum::<usize>()
    };
    while pages.len() > 1 && total(pages, Some(root)) > REPOSITORY_ROWS {
        remove_oldest(pages, Some(root));
    }
    while pages.len() > 1 && total(pages, None) > TOTAL_ROWS {
        remove_oldest(pages, None);
    }
}

fn remove_oldest(pages: &mut Vec<Entry>, root: Option<&Path>) {
    if let Some(oldest) = pages
        .iter()
        .enumerate()
        .filter(|(_, entry)| root.is_none_or(|root| entry.key.root == root))
        .min_by_key(|(_, entry)| entry.used)
        .map(|(index, _)| index)
    {
        pages.remove(oldest);
    }
}

#[cfg(test)]
#[path = "workspace_git_graph_cache_tests.rs"]
mod tests;
