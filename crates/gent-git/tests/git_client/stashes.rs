use gent_types::{WorkspaceGitErrorCode, WorkspaceGitOperation as Operation, WorkspaceGitResult};

use crate::support::{Fixture, applied_status};

fn stashes(fixture: &Fixture) -> Vec<gent_types::WorkspaceGitStashEntry> {
    match fixture.execute(Operation::Stashes) {
        WorkspaceGitResult::Stashes { stashes } => stashes,
        other => panic!("expected stashes, got {other:?}"),
    }
}

#[test]
fn a_stash_keeps_untracked_files_and_pops_them_back() {
    let fixture = Fixture::committed("stash");
    fixture.write("README.md", "edited\n");
    fixture.write("untracked file.txt", "new\n");
    let status = applied_status(fixture.execute(Operation::StashSave {
        message: Some("work in progress".into()),
    }));
    assert_eq!(status.files.len(), 0);
    let listed = stashes(&fixture);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].index, 0);
    assert!(listed[0].message.contains("work in progress"));
    assert_eq!(listed[0].hash.len(), 40);
    let status = applied_status(fixture.execute(Operation::StashPop {
        index: 0,
        hash: listed[0].hash.clone(),
    }));
    assert_eq!(status.files.len(), 2);
    assert_eq!(stashes(&fixture).len(), 0);
    fixture.execute(Operation::StashSave { message: None });
    let hash = stashes(&fixture)[0].hash.clone();
    fixture.execute(Operation::StashApply {
        index: 0,
        hash: hash.clone(),
    });
    assert_eq!(stashes(&fixture).len(), 1);
    fixture.execute(Operation::StashDrop { index: 0, hash });
    assert_eq!(stashes(&fixture).len(), 0);
}

#[test]
fn stashing_a_clean_tree_says_there_is_nothing_to_save() {
    let fixture = Fixture::committed("clean stash");
    let failure =
        gent_git::execute(&fixture.root, &Operation::StashSave { message: None }).unwrap_err();
    assert_eq!(failure.code, WorkspaceGitErrorCode::NothingToCommit);
}

#[test]
fn a_stash_operation_on_a_stale_list_changes_nothing() {
    let fixture = Fixture::committed("stale stash");
    fixture.write("README.md", "first\n");
    fixture.execute(Operation::StashSave {
        message: Some("first".into()),
    });
    let seen = stashes(&fixture);
    fixture.write("README.md", "second\n");
    fixture.execute(Operation::StashSave {
        message: Some("second".into()),
    });
    for operation in [
        Operation::StashDrop {
            index: 0,
            hash: seen[0].hash.clone(),
        },
        Operation::StashPop {
            index: 0,
            hash: seen[0].hash.clone(),
        },
        Operation::StashApply {
            index: 0,
            hash: String::new(),
        },
    ] {
        let failure = gent_git::execute(&fixture.root, &operation).unwrap_err();
        assert_eq!(failure.code, WorkspaceGitErrorCode::StashChanged);
    }
    let after = stashes(&fixture);
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].hash, seen[0].hash);
    assert_eq!(fixture.status().files.len(), 0);
    fixture.execute(Operation::StashDrop {
        index: 1,
        hash: seen[0].hash.clone(),
    });
    assert!(stashes(&fixture)[0].message.contains("second"));
}
