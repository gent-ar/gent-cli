use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation, WorkspaceGitResult,
    WorkspaceGitSequence,
};

use crate::support::{Fixture, applied_status};

fn failure(fixture: &Fixture, operation: Operation) -> gent_types::WorkspaceGitFailure {
    gent_git::execute(&fixture.root, &operation).unwrap_err()
}

fn branch_on(fixture: &Fixture, name: &str, file: &str, contents: &str) {
    fixture.execute(Operation::CreateBranch {
        name: name.into(),
        start_point: None,
        checkout: true,
    });
    fixture.write(file, contents);
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: format!("{name} change"),
        amend: false,
    });
}

#[test]
fn commits_amends_and_reports_nothing_to_commit() {
    let fixture = Fixture::committed("commit");
    assert_eq!(
        failure(
            &fixture,
            Operation::Commit {
                message: "empty".into(),
                amend: false
            }
        )
        .code,
        Code::NothingToCommit
    );
    fixture.write("a.txt", "a\n");
    fixture.execute(Operation::StageAll);
    let status = applied_status(fixture.execute(Operation::Commit {
        message: "add a".into(),
        amend: false,
    }));
    assert_eq!(status.files.len(), 0);
    fixture.execute(Operation::Commit {
        message: "add a, reworded".into(),
        amend: true,
    });
    let log = fixture.git(&["log", "--format=%s"]);
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["add a, reworded", "initial"]
    );
}

#[test]
fn deleting_an_unmerged_branch_is_typed_and_force_deletes() {
    let fixture = Fixture::committed("branches");
    branch_on(&fixture, "topic", "topic.txt", "topic\n");
    fixture.execute(Operation::CheckoutBranch {
        branch: "main".into(),
    });
    let refused = failure(
        &fixture,
        Operation::DeleteBranch {
            name: "topic".into(),
            force: false,
        },
    );
    assert_eq!(refused.code, Code::BranchNotMerged);
    assert!(
        refused.message.contains("not fully merged"),
        "{}",
        refused.message
    );
    fixture.execute(Operation::DeleteBranch {
        name: "topic".into(),
        force: true,
    });
    let WorkspaceGitResult::Branches { branches } = fixture.execute(Operation::Branches) else {
        panic!("expected branches");
    };
    assert_eq!(
        branches
            .iter()
            .map(|branch| branch.name.as_str())
            .collect::<Vec<_>>(),
        vec!["main"]
    );
    assert!(branches[0].is_current);
}

#[test]
fn detached_checkout_reports_the_head_commit() {
    let fixture = Fixture::committed("detached");
    let head = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let status = applied_status(fixture.execute(Operation::CheckoutCommit {
        commit: head.clone(),
    }));
    assert_eq!(status.branch, None);
    assert_eq!(status.detached_head.as_deref(), Some(head.as_str()));
}

#[test]
fn a_merge_conflict_reports_its_files_and_can_be_aborted_or_continued() {
    let fixture = Fixture::committed("conflict");
    branch_on(&fixture, "theirs", "README.md", "theirs\n");
    fixture.execute(Operation::CheckoutBranch {
        branch: "main".into(),
    });
    fixture.write("README.md", "ours\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "ours".into(),
        amend: false,
    });
    let conflict = failure(
        &fixture,
        Operation::Merge {
            branch: "theirs".into(),
        },
    );
    assert_eq!(conflict.code, Code::Conflict);
    let status = fixture.status();
    assert_eq!(status.operation, Some(WorkspaceGitSequence::Merge));
    assert_eq!(status.conflicted, vec!["README.md".to_owned()]);
    assert_eq!(fixture.file("README.md"), Some(('U', 'U')));
    let status = applied_status(fixture.execute(Operation::AbortOperation));
    assert_eq!(status.operation, None);
    assert_eq!(status.conflicted.len(), 0);
    assert_eq!(
        failure(&fixture, Operation::AbortOperation).code,
        Code::NoOperationInProgress
    );
    failure(
        &fixture,
        Operation::Merge {
            branch: "theirs".into(),
        },
    );
    fixture.write("README.md", "resolved\n");
    fixture.execute(Operation::Stage {
        paths: vec!["README.md".into()],
    });
    let status = applied_status(fixture.execute(Operation::ContinueOperation));
    assert_eq!(status.operation, None);
    assert!(
        fixture
            .git(&["log", "-1", "--format=%s"])
            .starts_with("Merge branch 'theirs'")
    );
}

#[test]
fn a_conflicting_cherry_pick_is_typed_and_abortable() {
    let fixture = Fixture::committed("cherry");
    branch_on(&fixture, "source", "README.md", "source\n");
    let picked = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.execute(Operation::CheckoutBranch {
        branch: "main".into(),
    });
    fixture.write("README.md", "main\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "main".into(),
        amend: false,
    });
    assert_eq!(
        failure(&fixture, Operation::CherryPick { commit: picked }).code,
        Code::Conflict
    );
    assert_eq!(
        fixture.status().operation,
        Some(WorkspaceGitSequence::CherryPick)
    );
    let status = applied_status(fixture.execute(Operation::AbortOperation));
    assert_eq!(status.operation, None);
}
