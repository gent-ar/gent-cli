use std::{path::Path, sync::mpsc};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitStatus};

use super::{coalesced, gate};

fn named(root: &str) -> WorkspaceGitStatus {
    WorkspaceGitStatus {
        repository_root: root.into(),
        branch: None,
        detached_head: None,
        unborn: true,
        upstream: None,
        ahead: 0,
        behind: 0,
        files: Vec::new(),
        truncated: false,
        operation: None,
        conflicted: Vec::new(),
    }
}

#[test]
fn a_status_read_after_a_mutation_never_joins_a_flight_that_started_before_it() {
    let root = Path::new("/gate-test/repository");
    let (started, on_start) = mpsc::channel();
    let (release, on_release) = mpsc::channel::<()>();
    let stale = std::thread::spawn(move || {
        coalesced(root, move || {
            started.send(()).unwrap();
            on_release.recv().unwrap();
            Ok(named("before"))
        })
    });
    on_start.recv().unwrap();
    gate(root).mutate(|| ());
    let fresh = coalesced(root, || Ok(named("after"))).unwrap();
    assert_eq!(fresh.repository_root, "after");
    release.send(()).unwrap();
    assert_eq!(stale.join().unwrap().unwrap().repository_root, "before");
}

#[test]
fn a_mutation_wakes_followers_of_its_repository_only() {
    let mut followed = gate(Path::new("/gate-test/followed")).changes();
    let mut other = gate(Path::new("/gate-test/other")).changes();
    let failed: Result<(), WorkspaceGitFailure> =
        gate(Path::new("/gate-test/followed")).mutate(|| {
            Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitFailed,
                "x",
            ))
        });
    assert!(failed.is_err());
    assert!(followed.has_changed().unwrap());
    assert!(!other.has_changed().unwrap());
    followed.borrow_and_update();
    other.borrow_and_update();
}

#[test]
fn creating_a_pull_request_never_holds_up_a_push() {
    let gate = gate(Path::new("/gate-test/pull-request"));
    let (done, on_done) = mpsc::channel();
    gate.pull_request(|| {
        let other = std::sync::Arc::clone(&gate);
        std::thread::spawn(move || {
            other.transfer(|| ());
            done.send(()).unwrap();
        });
        on_done
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
    });
}
