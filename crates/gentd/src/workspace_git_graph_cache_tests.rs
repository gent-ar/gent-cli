use std::{
    path::Path,
    time::{Duration, Instant},
};

use gent_types::{
    WorkspaceGitGraphRefs as Refs, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use super::{PREFETCH_PAGE, Registration, read, state};
use crate::workspace_git_api::tests::{git, repository};

fn first_page() -> Operation {
    Operation::Graph {
        limit: PREFETCH_PAGE,
        cursor: None,
        refs: Refs::default(),
        search: None,
    }
}

fn refs_version(result: &WorkspaceGitResult) -> String {
    match result {
        WorkspaceGitResult::Graph { refs_version, .. } => refs_version.clone(),
        other => panic!("unexpected {other:?}"),
    }
}

fn cached_pages(root: &Path) -> usize {
    state()
        .pages
        .iter()
        .filter(|entry| entry.key.root == root)
        .count()
}

fn observe(registration: &Registration, directory: &Path) -> gent_git::Repository {
    let repository = gent_git::Repository::require(directory).unwrap();
    let generation = crate::workspace_git_gate::gate(repository.root()).generation();
    let version = gent_git::refs_version(&repository).unwrap();
    registration.observe(Some(&repository), Some(&version), generation);
    repository
}

fn wait_for_pages(root: &Path, count: usize) {
    let started = Instant::now();
    while cached_pages(root) < count {
        assert!(started.elapsed() < Duration::from_secs(30), "no prefetch");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_followed_repository_is_prefetched_and_served_from_memory_until_its_refs_move() {
    let directory = repository();
    let path = directory.path().display().to_string();
    let registration = Registration::new(&path);
    let repository = observe(&registration, directory.path());
    wait_for_pages(repository.root(), 1);
    let started = Instant::now();
    let warm = read(directory.path(), &first_page()).unwrap();
    assert!(started.elapsed() < Duration::from_millis(50));
    let fresh = gent_git::execute(directory.path(), &first_page()).unwrap();
    assert_eq!(warm, fresh);
    git(directory.path(), &["tag", "v1"]);
    observe(&registration, directory.path());
    let moved = read(directory.path(), &first_page()).unwrap();
    assert_ne!(refs_version(&moved), refs_version(&warm));
    assert_eq!(
        moved,
        gent_git::execute(directory.path(), &first_page()).unwrap()
    );
    drop(registration);
    assert_eq!(cached_pages(repository.root()), 0);
}

#[test]
fn a_mutation_through_gentd_bypasses_the_cache_until_the_follow_reads_again() {
    let directory = repository();
    let path = directory.path().display().to_string();
    let registration = Registration::new(&path);
    let repository = observe(&registration, directory.path());
    wait_for_pages(repository.root(), 1);
    let before = read(directory.path(), &first_page()).unwrap();
    crate::workspace_git_gate::gate(repository.root()).mutate(|| {
        gent_git::execute(
            directory.path(),
            &Operation::CreateBranch {
                name: "feature".into(),
                start_point: None,
                checkout: false,
            },
        )
        .unwrap()
    });
    let after = read(directory.path(), &first_page()).unwrap();
    assert_ne!(refs_version(&after), refs_version(&before));
    assert_eq!(
        after,
        gent_git::execute(directory.path(), &first_page()).unwrap()
    );
}

#[test]
fn cached_rows_stay_within_the_repository_bound() {
    let directory = repository();
    for index in 0..30 {
        git(
            directory.path(),
            &[
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                &format!("c{index}"),
            ],
        );
    }
    let root = gent_git::Repository::require(directory.path()).unwrap();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let operation = Operation::Graph {
            limit: 1,
            cursor: cursor.take(),
            refs: Refs::default(),
            search: None,
        };
        match read(directory.path(), &operation).unwrap() {
            WorkspaceGitResult::Graph { cursor: next, .. } => {
                pages += 1;
                match next {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(pages, 31);
    assert_eq!(cached_pages(root.root()), 31);
    let mut pages = (0..12_u64)
        .map(|used| super::Entry {
            key: super::Key {
                root: root.root().to_path_buf(),
                refs_version: "v".into(),
                limit: 1_000,
                cursor: Some(used.to_string()),
                refs: String::new(),
                search: None,
            },
            result: WorkspaceGitResult::Graph {
                rows: Vec::new(),
                cursor: None,
                refs_version: "v".into(),
            },
            rows: 1_000,
            used,
        })
        .collect::<Vec<_>>();
    super::evict(&mut pages, root.root());
    assert_eq!(
        pages.iter().map(|entry| entry.used).collect::<Vec<_>>(),
        [8, 9, 10, 11]
    );
}

fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = work();
    (value, started.elapsed())
}

#[test]
#[ignore = "timing: set GENT_GIT_GRAPH_TIMING_REPOSITORY and run alone with --nocapture"]
fn graph_pages_of_the_repository_named_by_the_environment_are_timed() {
    let Ok(directory) = std::env::var("GENT_GIT_GRAPH_TIMING_REPOSITORY") else {
        return;
    };
    let directory = Path::new(&directory);
    let repository = gent_git::Repository::require(directory).unwrap();
    let version = gent_git::refs_version(&repository).unwrap();
    let first = gent_git::GraphRead {
        limit: PREFETCH_PAGE,
        cursor: None,
        refs: &Refs::default(),
        search: None,
    };
    let (_, one_process) =
        timed(|| gent_git::graph(&repository, &first, Some(version.clone())).unwrap());
    let (_, unfollowed) = timed(|| read(directory, &first_page()).unwrap());
    let search = Operation::Graph {
        limit: PREFETCH_PAGE,
        cursor: None,
        refs: Refs::default(),
        search: Some("no commit says this".into()),
    };
    let (_, searched) = timed(|| read(directory, &search).unwrap());
    let registration = Registration::new(&directory.display().to_string());
    observe(&registration, directory);
    let started = Instant::now();
    while !state().prefetching.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(30), "no prefetch");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (page, warm) = timed(|| read(directory, &first_page()).unwrap());
    let WorkspaceGitResult::Graph { cursor, .. } = page else {
        panic!("unexpected {page:?}")
    };
    let next = Operation::Graph {
        limit: PREFETCH_PAGE,
        cursor,
        refs: Refs::default(),
        search: None,
    };
    let (_, warm_next) = timed(|| read(directory, &next).unwrap());
    println!(
        "graph timing {}: cold page, one git process {} ms; cold page without a follow {} ms; warm first page {} us; warm next page {} us; full-history search {} ms",
        directory.display(),
        one_process.as_millis(),
        unfollowed.as_millis(),
        warm.as_micros(),
        warm_next.as_micros(),
        searched.as_millis()
    );
    assert!(warm < Duration::from_millis(50) && warm_next < Duration::from_millis(50));
}
