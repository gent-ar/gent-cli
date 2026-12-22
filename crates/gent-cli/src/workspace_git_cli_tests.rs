use gent_protocol::{
    Hello, Negotiated, WORKSPACE_GIT_CAPABILITY, WireFrame, WorkspaceGitFrame, read_frame,
    read_json_frame, write_frame, write_json_frame,
};
use gent_types::{
    CapabilitySet, PROTOCOL_MAX, WorkspaceGitErrorCode, WorkspaceGitOperation, WorkspaceGitResult,
};
use serde_json::Value;
use tokio::net::UnixListener;

use super::{DirectoryTarget, WorkspaceGitCommand, execute};
use crate::cli_error::CliError;

fn daemon(
    directory: &tempfile::TempDir,
    reply: impl Fn(WorkspaceGitFrame) -> Value + Send + 'static,
) {
    let listener = UnixListener::bind(directory.path().join("gentd.sock")).unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert!(matches!(
            read_frame(&mut stream).await.unwrap(),
            WireFrame::Hello(Hello { .. })
        ));
        write_frame(
            &mut stream,
            &WireFrame::Negotiated(Negotiated {
                protocol: PROTOCOL_MAX,
                capabilities: CapabilitySet(vec![WORKSPACE_GIT_CAPABILITY.into()]),
            }),
        )
        .await
        .unwrap();
        while let Ok(frame) = read_json_frame::<_, WorkspaceGitFrame>(&mut stream).await {
            write_json_frame(&mut stream, &reply(frame)).await.unwrap();
        }
    });
}

#[tokio::test]
async fn a_typed_git_failure_exits_with_its_code() {
    let directory = tempfile::tempdir().unwrap();
    daemon(&directory, |frame| {
        let WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            operation,
        } = frame
        else {
            panic!("unexpected {frame:?}")
        };
        assert_eq!(operation, WorkspaceGitOperation::Push);
        serde_json::to_value(WorkspaceGitFrame::GitFailed {
            request_id,
            directory,
            code: WorkspaceGitErrorCode::NoRemote,
            message: "no remote is configured".into(),
            status: None,
        })
        .unwrap()
    });
    let error = execute(
        Some(directory.path().into()),
        true,
        WorkspaceGitCommand::Run {
            target: DirectoryTarget {
                workspace_id: None,
                path: Some(directory.path().into()),
            },
            operation: r#"{"kind":"push"}"#.into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<CliError>().unwrap().code(),
        Some("noRemote")
    );
}

#[tokio::test]
async fn sub_repos_sends_the_directory_and_prints_the_reply() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let expected = workspace.path().display().to_string();
    daemon(&directory, move |frame| match frame {
        WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            operation: WorkspaceGitOperation::SubRepositories,
        } => {
            assert_eq!(directory, expected);
            serde_json::to_value(WorkspaceGitFrame::GitReply {
                request_id,
                directory,
                result: WorkspaceGitResult::SubRepositories {
                    paths: vec!["/repo".into()],
                },
            })
            .unwrap()
        }
        frame => panic!("unexpected {frame:?}"),
    });
    let reply = execute(
        Some(directory.path().into()),
        true,
        WorkspaceGitCommand::SubRepos {
            target: DirectoryTarget {
                workspace_id: None,
                path: Some(workspace.path().into()),
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(reply["body"]["result"]["paths"][0], "/repo");
}

#[tokio::test]
async fn an_unknown_workspace_id_is_reported_with_the_daemon_code() {
    let directory = tempfile::tempdir().unwrap();
    daemon(
        &directory,
        |_| serde_json::json!({"type":"error","body":{"code":"workspaceNotFound","message":"workspace was not found"}}),
    );
    let error = execute(
        Some(directory.path().into()),
        true,
        WorkspaceGitCommand::Status {
            target: DirectoryTarget {
                workspace_id: Some("workspace-missing".into()),
                path: None,
            },
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<CliError>().unwrap().code(),
        Some("workspaceNotFound")
    );
}

#[tokio::test]
async fn status_by_workspace_id_reports_status_branches_worktrees_and_stashes() {
    let directory = tempfile::tempdir().unwrap();
    daemon(&directory, |frame| match frame {
        WorkspaceGitFrame::ResolveIdRequest {
            request_id,
            workspace_id,
        } => {
            assert_eq!(workspace_id, "workspace-1");
            serde_json::to_value(WorkspaceGitFrame::Resolved {
                request_id,
                workspace_id,
                canonical_path: "/repo".into(),
            })
            .unwrap()
        }
        WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            operation,
        } => {
            assert_eq!(directory, "/repo");
            let result = match operation {
                WorkspaceGitOperation::Status => WorkspaceGitResult::Status { status: None },
                WorkspaceGitOperation::Branches => WorkspaceGitResult::Branches {
                    branches: Vec::new(),
                },
                WorkspaceGitOperation::Worktrees => WorkspaceGitResult::Worktrees {
                    worktrees: Vec::new(),
                },
                WorkspaceGitOperation::Stashes => WorkspaceGitResult::Stashes {
                    stashes: Vec::new(),
                },
                operation => panic!("unexpected {operation:?}"),
            };
            serde_json::to_value(WorkspaceGitFrame::GitReply {
                request_id,
                directory,
                result,
            })
            .unwrap()
        }
        frame => panic!("unexpected {frame:?}"),
    });
    let reply = execute(
        Some(directory.path().into()),
        true,
        WorkspaceGitCommand::Status {
            target: DirectoryTarget {
                workspace_id: Some("workspace-1".into()),
                path: None,
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(reply["directory"], "/repo");
    assert_eq!(reply["branches"], serde_json::json!([]));
    assert_eq!(reply["worktrees"], serde_json::json!([]));
    assert_eq!(reply["stashes"], serde_json::json!([]));
    assert!(reply["status"].is_null());
}
