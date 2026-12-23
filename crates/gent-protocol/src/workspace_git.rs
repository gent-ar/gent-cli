use gent_types::{
    WorkspaceGitDiffScope, WorkspaceGitErrorCode, WorkspaceGitOperation, WorkspaceGitResult,
    WorkspaceGitStatus,
};
use serde::{Deserialize, Serialize};

pub const WORKSPACE_GIT_CAPABILITY: &str = "workspace-git-v2";
pub const WORKSPACE_GIT_TEXT_CAPABILITY: &str = "workspace-git-text-v1";
pub const WORKSPACE_GIT_PULL_REQUEST_CAPABILITY: &str = "workspace-git-pull-request-v1";
pub const WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY: &str = "workspace-git-branch-diff-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceGitFrame {
    GitRequest {
        request_id: String,
        directory: String,
        operation: WorkspaceGitOperation,
    },
    GitReply {
        request_id: String,
        directory: String,
        result: WorkspaceGitResult,
    },
    GitFailed {
        request_id: String,
        directory: String,
        code: WorkspaceGitErrorCode,
        message: String,
        status: Option<WorkspaceGitStatus>,
    },
    GitFollow {
        request_id: String,
        directory: String,
    },
    GitStatusChanged {
        request_id: String,
        directory: String,
        status: Option<WorkspaceGitStatus>,
        refs_version: Option<String>,
    },
    GitStatusFailed {
        request_id: String,
        directory: String,
        code: WorkspaceGitErrorCode,
        message: String,
    },
    ResolveRequest {
        request_id: String,
        workspace_path: String,
    },
    ResolveIdRequest {
        request_id: String,
        workspace_id: String,
    },
    Resolved {
        request_id: String,
        workspace_id: String,
        canonical_path: String,
    },
}

impl WorkspaceGitFrame {
    #[must_use]
    pub const fn operation_capability(&self) -> Option<&'static str> {
        match self {
            Self::GitRequest {
                operation:
                    WorkspaceGitOperation::Diff {
                        scope: WorkspaceGitDiffScope::Branch,
                        ..
                    },
                ..
            } => Some(WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY),
            Self::GitRequest {
                operation: WorkspaceGitOperation::WriteText { .. },
                ..
            } => Some(WORKSPACE_GIT_TEXT_CAPABILITY),
            Self::GitRequest {
                operation:
                    WorkspaceGitOperation::PullRequestState { .. }
                    | WorkspaceGitOperation::CreatePullRequest { .. },
                ..
            } => Some(WORKSPACE_GIT_PULL_REQUEST_CAPABILITY),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WORKSPACE_GIT_CAPABILITY, WorkspaceGitFrame};
    use gent_types::{WorkspaceGitErrorCode, WorkspaceGitOperation, WorkspaceGitResult};
    use serde_json::json;

    #[test]
    fn requests_and_replies_use_the_documented_shapes() {
        let request: WorkspaceGitFrame = serde_json::from_value(json!({
            "type": "gitRequest",
            "body": {
                "requestId": "r1",
                "directory": "/work/repo",
                "operation": {"kind": "stage", "paths": ["a b.txt"]}
            }
        }))
        .unwrap();
        assert_eq!(
            request,
            WorkspaceGitFrame::GitRequest {
                request_id: "r1".into(),
                directory: "/work/repo".into(),
                operation: WorkspaceGitOperation::Stage {
                    paths: vec!["a b.txt".into()]
                },
            }
        );
        let reply = WorkspaceGitFrame::GitReply {
            request_id: "r1".into(),
            directory: "/work/repo".into(),
            result: WorkspaceGitResult::Status { status: None },
        };
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            json!({"type": "gitReply", "body": {
                "requestId": "r1",
                "directory": "/work/repo",
                "result": {"kind": "status", "status": null}
            }})
        );
        let failed = WorkspaceGitFrame::GitFailed {
            request_id: "r2".into(),
            directory: "/work/repo".into(),
            code: WorkspaceGitErrorCode::BranchNotMerged,
            message: "error: the branch 'x' is not fully merged.".into(),
            status: None,
        };
        assert_eq!(
            serde_json::to_value(&failed).unwrap()["body"]["code"],
            json!("branchNotMerged")
        );
        assert_eq!(WORKSPACE_GIT_CAPABILITY, "workspace-git-v2");
    }

    #[test]
    fn unknown_fields_and_unknown_operations_are_rejected() {
        for operation in [
            json!({"kind": "stage", "paths": [], "extra": true}),
            json!({"kind": "rebaseInteractive"}),
        ] {
            let frame = json!({
                "type": "gitRequest",
                "body": {"requestId": "r", "directory": "/d", "operation": operation}
            });
            assert!(serde_json::from_value::<WorkspaceGitFrame>(frame).is_err());
        }
    }
}
