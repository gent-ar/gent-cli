use std::time::Duration;

use gent_protocol::{WorkspaceGitFrame, read_json_frame};
use gent_types::WorkspaceGitStatus;
use tokio::io::DuplexStream;

use crate::workspace_git_api::tests::{git, repository};

async fn next(client: &mut DuplexStream) -> Option<WorkspaceGitStatus> {
    let frame = tokio::time::timeout(Duration::from_secs(20), read_json_frame(client))
        .await
        .expect("a status push arrived")
        .unwrap();
    let WorkspaceGitFrame::GitStatusChanged {
        request_id, status, ..
    } = frame
    else {
        panic!("unexpected {frame:?}")
    };
    assert_eq!(request_id, "follow");
    status
}

async fn quiet(client: &mut DuplexStream) {
    let push = tokio::time::timeout(
        Duration::from_millis(1_500),
        read_json_frame::<_, WorkspaceGitFrame>(client),
    )
    .await;
    assert!(
        push.is_err(),
        "nothing changed but a status was pushed: {push:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_gets_status_now_then_only_when_tracked_state_changes() {
    let directory = repository();
    std::fs::write(directory.path().join(".gitignore"), "build/\n").unwrap();
    git(directory.path(), &["add", ".gitignore"]);
    git(directory.path(), &["commit", "--quiet", "-m", "ignore"]);
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let path = directory.path().display().to_string();
    let follow = tokio::spawn(super::serve(server, "follow".into(), path));
    let initial = next(&mut client).await.unwrap();
    assert_eq!(initial.files.len(), 0);
    quiet(&mut client).await;
    std::fs::create_dir(directory.path().join("build")).unwrap();
    std::fs::write(directory.path().join("build").join("out.o"), "x").unwrap();
    quiet(&mut client).await;
    std::fs::write(directory.path().join("caf\u{e9}.txt"), "x\n").unwrap();
    let changed = next(&mut client).await.unwrap();
    assert_eq!(changed.files[0].path, "caf\u{e9}.txt");
    git(directory.path(), &["add", "--all"]);
    let staged = next(&mut client).await.unwrap();
    assert_eq!(staged.files[0].index_status, 'A');
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), follow)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mutation_through_gentd_is_pushed_to_followers() {
    let directory = repository();
    std::fs::write(directory.path().join("b.txt"), "x\n").unwrap();
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let path = directory.path().display().to_string();
    let _follow = tokio::spawn(super::serve(server, "follow".into(), path));
    assert_eq!(next(&mut client).await.unwrap().files[0].index_status, '?');
    let root = gent_git::Repository::require(directory.path()).unwrap();
    crate::workspace_git_gate::gate(root.root()).mutate(|| {
        gent_git::execute(
            directory.path(),
            &gent_types::WorkspaceGitOperation::StageAll,
        )
        .unwrap()
    });
    assert_eq!(next(&mut client).await.unwrap().files[0].index_status, 'A');
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_folder_is_only_reread_when_a_repository_appears_in_it() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path();
    assert!(!super::relevant(None, vec![folder.join("notes.txt")], folder).await);
    assert!(super::relevant(None, vec![folder.join(".git").join("HEAD")], folder).await);
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let path = folder.display().to_string();
    let _follow = tokio::spawn(super::serve(server, "follow".into(), path));
    assert!(next(&mut client).await.is_none());
    std::fs::write(folder.join("notes.txt"), "x").unwrap();
    quiet(&mut client).await;
    git(folder, &["init", "--quiet", "--initial-branch=main"]);
    assert_eq!(
        next(&mut client).await.unwrap().branch.as_deref(),
        Some("main")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_status_read_is_reported_as_an_error_and_the_last_status_is_kept() {
    let directory = repository();
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let path = directory.path().display().to_string();
    let _follow = tokio::spawn(super::serve(server, "follow".into(), path));
    let initial = next(&mut client).await.unwrap();
    let index = directory.path().join(".git").join("index");
    let saved = std::fs::read(&index).unwrap();
    std::fs::write(&index, b"not an index").unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(20), read_json_frame(&mut client))
        .await
        .unwrap()
        .unwrap();
    let WorkspaceGitFrame::GitStatusFailed { request_id, .. } = frame else {
        panic!("unexpected {frame:?}")
    };
    assert_eq!(request_id, "follow");
    std::fs::write(&index, saved).unwrap();
    quiet(&mut client).await;
    std::fs::write(directory.path().join("new.txt"), "x").unwrap();
    let changed = next(&mut client).await.unwrap();
    assert_eq!(changed.files.len(), initial.files.len() + 1);
}

async fn refs_version(client: &mut DuplexStream) -> (Option<WorkspaceGitStatus>, Option<String>) {
    let frame = tokio::time::timeout(Duration::from_secs(20), read_json_frame(client))
        .await
        .unwrap()
        .unwrap();
    let WorkspaceGitFrame::GitStatusChanged {
        status,
        refs_version,
        ..
    } = frame
    else {
        panic!("unexpected {frame:?}")
    };
    (status, refs_version)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ref_change_without_a_status_change_is_pushed_with_a_new_refs_version() {
    let directory = repository();
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let path = directory.path().display().to_string();
    let _follow = tokio::spawn(super::serve(server, "follow".into(), path));
    let (status, before) = refs_version(&mut client).await;
    let graph = |directory: &std::path::Path| match gent_git::execute(
        directory,
        &gent_types::WorkspaceGitOperation::Graph {
            limit: 10,
            cursor: None,
            refs: gent_types::WorkspaceGitGraphRefs::default(),
            search: None,
        },
    )
    .unwrap()
    {
        gent_types::WorkspaceGitResult::Graph { refs_version, .. } => refs_version,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(before.as_deref(), Some(graph(directory.path()).as_str()));
    git(directory.path(), &["tag", "v1"]);
    let (unchanged, after) = refs_version(&mut client).await;
    assert_eq!(unchanged, status);
    assert_ne!(after, before);
    assert_eq!(after.as_deref(), Some(graph(directory.path()).as_str()));
}
