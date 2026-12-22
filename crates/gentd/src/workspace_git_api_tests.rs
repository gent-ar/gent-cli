use std::{path::Path, process::Command};

use gent_protocol::WorkspaceGitFrame;
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_types::{CapabilitySet, WorkspaceGitErrorCode, WorkspaceGitOperation, WorkspaceGitResult};

use crate::workspace_git_api::exchange;

pub(crate) fn git(directory: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap()
            .success()
    );
}

pub(crate) fn repository() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    git(
        directory.path(),
        &["init", "--quiet", "--initial-branch=main"],
    );
    git(
        directory.path(),
        &["config", "user.email", "test@example.com"],
    );
    git(directory.path(), &["config", "user.name", "Test"]);
    git(directory.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(directory.path().join("a.txt"), "one\n").unwrap();
    git(directory.path(), &["add", "a.txt"]);
    git(directory.path(), &["commit", "--quiet", "-m", "first"]);
    directory
}

fn coordinator() -> Coordinator<SqliteLedger> {
    Coordinator::new(SqliteLedger::in_memory().unwrap(), CapabilitySet::default())
}

fn request(directory: &Path, operation: WorkspaceGitOperation) -> WorkspaceGitFrame {
    exchange(
        &coordinator(),
        &SqliteLedger::in_memory().unwrap(),
        WorkspaceGitFrame::GitRequest {
            request_id: "request-1".into(),
            directory: directory.display().to_string(),
            operation,
        },
    )
    .unwrap()
}

#[test]
fn a_mutation_reply_carries_the_status_after_the_mutation() {
    let directory = repository();
    std::fs::write(directory.path().join("new file.txt"), "x\n").unwrap();
    let reply = request(
        directory.path(),
        WorkspaceGitOperation::Stage {
            paths: vec!["new file.txt".into()],
        },
    );
    let WorkspaceGitFrame::GitReply {
        request_id,
        result: WorkspaceGitResult::Applied {
            status: Some(status),
        },
        ..
    } = reply
    else {
        panic!("unexpected {reply:?}")
    };
    assert_eq!(request_id, "request-1");
    assert_eq!(status.files[0].path, "new file.txt");
    assert_eq!(status.files[0].index_status, 'A');
    let WorkspaceGitFrame::GitReply {
        result: WorkspaceGitResult::Status { status: Some(read) },
        ..
    } = request(directory.path(), WorkspaceGitOperation::Status)
    else {
        panic!("status was not answered")
    };
    assert_eq!(read, status);
}

#[test]
fn a_failed_mutation_is_typed_and_still_reports_fresh_status() {
    let directory = repository();
    let reply = request(directory.path(), WorkspaceGitOperation::Push);
    let WorkspaceGitFrame::GitFailed { code, status, .. } = reply else {
        panic!("unexpected {reply:?}")
    };
    assert_eq!(code, WorkspaceGitErrorCode::NoRemote);
    assert_eq!(status.unwrap().branch.as_deref(), Some("main"));
}

#[test]
fn status_of_a_plain_directory_is_null_and_mutations_there_are_not_repository() {
    let directory = tempfile::tempdir().unwrap();
    assert!(matches!(
        request(directory.path(), WorkspaceGitOperation::Status),
        WorkspaceGitFrame::GitReply {
            result: WorkspaceGitResult::Status { status: None },
            ..
        }
    ));
    assert!(matches!(
        request(directory.path(), WorkspaceGitOperation::StageAll),
        WorkspaceGitFrame::GitFailed {
            code: WorkspaceGitErrorCode::NotRepository,
            status: None,
            ..
        }
    ));
}

#[test]
fn sub_repositories_list_nested_repositories() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("repo-a")).unwrap();
    git(&directory.path().join("repo-a"), &["init", "--quiet"]);
    let WorkspaceGitFrame::GitReply {
        result: WorkspaceGitResult::SubRepositories { paths },
        ..
    } = request(directory.path(), WorkspaceGitOperation::SubRepositories)
    else {
        panic!("sub-repositories were not answered")
    };
    assert_eq!(paths.len(), 1);
    assert!(paths[0].ends_with("repo-a"));
    assert!(!paths[0].starts_with(r"\\?\"));
}

#[test]
fn resolve_registers_the_workspace_and_reports_its_identity() {
    let directory = tempfile::tempdir().unwrap();
    let coordinator = coordinator();
    let reply = exchange(
        &coordinator,
        &SqliteLedger::in_memory().unwrap(),
        WorkspaceGitFrame::ResolveRequest {
            request_id: "resolve".into(),
            workspace_path: directory.path().display().to_string(),
        },
    )
    .unwrap();
    let WorkspaceGitFrame::Resolved { workspace_id, .. } = reply else {
        panic!("unexpected {reply:?}")
    };
    assert!(coordinator.workspace(&workspace_id).unwrap().is_some());
}

#[test]
fn server_frames_sent_by_a_client_are_rejected() {
    let frame = WorkspaceGitFrame::GitStatusChanged {
        request_id: "r".into(),
        directory: "/d".into(),
        status: None,
        refs_version: None,
    };
    assert!(exchange(&coordinator(), &SqliteLedger::in_memory().unwrap(), frame).is_err());
}

#[test]
fn a_network_transfer_in_progress_never_blocks_local_operations() {
    let directory = repository();
    let root = gent_git::Repository::require(directory.path()).unwrap();
    let gate = crate::workspace_git_gate::gate(root.root());
    let (started, on_start) = std::sync::mpsc::channel();
    let (release, on_release) = std::sync::mpsc::channel::<()>();
    let transfer = std::thread::spawn(move || {
        gate.transfer(|| {
            started.send(()).unwrap();
            on_release.recv().unwrap();
        });
    });
    on_start.recv().unwrap();
    std::fs::write(directory.path().join("b.txt"), "b\n").unwrap();
    let reply = request(directory.path(), WorkspaceGitOperation::StageAll);
    assert!(matches!(
        reply,
        WorkspaceGitFrame::GitReply {
            result: WorkspaceGitResult::Applied { .. },
            ..
        }
    ));
    release.send(()).unwrap();
    transfer.join().unwrap();
}
