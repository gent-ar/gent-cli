use crate::{
    cli_error::{CliError, Failure},
    local_ipc::{LocalStream, connect_and_negotiate},
};
use clap::{Args, Subcommand};
use gent_protocol::{WORKSPACE_GIT_CAPABILITY, WorkspaceGitFrame};
use gent_types::{WorkspaceGitOperation, WorkspaceGitResult, WorkspaceGitStatus};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Subcommand)]
pub(crate) enum WorkspaceGitCommand {
    #[command(about = "Show the Git status of a directory")]
    Status {
        #[command(flatten)]
        target: DirectoryTarget,
    },
    #[command(about = "List the repositories a directory contains")]
    SubRepos {
        #[command(flatten)]
        target: DirectoryTarget,
    },
    #[command(about = "Run one workspace Git operation given as JSON")]
    Run {
        #[command(flatten)]
        target: DirectoryTarget,
        #[arg(help = "Operation JSON, for example {\"kind\":\"stage\",\"paths\":[\"a.txt\"]}")]
        operation: String,
    },
}

#[derive(Debug, Args)]
pub(crate) struct DirectoryTarget {
    #[arg(
        long,
        conflicts_with = "path",
        help = "Durable workspace id reported by conversation summaries"
    )]
    workspace_id: Option<String>,
    #[arg(
        long,
        help = "Directory to operate on [default: the current directory]"
    )]
    path: Option<PathBuf>,
}

pub(crate) async fn execute(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    command: WorkspaceGitCommand,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (target, operations) = match command {
        WorkspaceGitCommand::Status { target } => (
            target,
            vec![
                WorkspaceGitOperation::Status,
                WorkspaceGitOperation::Branches,
                WorkspaceGitOperation::Worktrees,
                WorkspaceGitOperation::Stashes,
            ],
        ),
        WorkspaceGitCommand::SubRepos { target } => {
            (target, vec![WorkspaceGitOperation::SubRepositories])
        }
        WorkspaceGitCommand::Run { target, operation } => (
            target,
            vec![serde_json::from_str(&operation).map_err(|error| {
                CliError::new(Failure::Rejected, format!("invalid Git operation: {error}"))
            })?],
        ),
    };
    let (mut stream, capabilities) = connect_and_negotiate(data_dir, no_autostart).await?;
    if !supports(&capabilities) {
        return Err(
            CliError::new(Failure::Unavailable, "gentd does not expose workspace Git").into(),
        );
    }
    let directory = match (target.workspace_id, target.path) {
        (Some(workspace_id), _) => resolve_id(&mut stream, workspace_id).await?,
        (None, Some(path)) => path.display().to_string(),
        (None, None) => std::env::current_dir()?.display().to_string(),
    };
    let mut results = serde_json::Map::new();
    let single = operations.len() == 1;
    for operation in operations {
        match exchange(&mut stream, directory.clone(), operation).await? {
            WorkspaceGitFrame::GitFailed { code, message, .. } => {
                return Err(CliError::daemon(code.as_str(), message).into());
            }
            reply if single => return Ok(serde_json::to_value(reply)?),
            WorkspaceGitFrame::GitReply { result, .. } => {
                let mut value = serde_json::to_value(result)?;
                if let Some(Value::String(kind)) = value
                    .as_object_mut()
                    .and_then(|object| object.remove("kind"))
                {
                    let content = value
                        .as_object_mut()
                        .and_then(|object| object.remove(&kind));
                    results.insert(kind, content.unwrap_or(value));
                }
            }
            _ => return Err("gentd returned an unexpected workspace Git reply".into()),
        }
    }
    Ok(
        serde_json::json!({"directory": directory, "status": results.remove("status"), "branches": results.remove("branches"), "worktrees": results.remove("worktrees"), "stashes": results.remove("stashes")}),
    )
}

async fn resolve_id(
    stream: &mut LocalStream,
    workspace_id: String,
) -> Result<String, Box<dyn std::error::Error>> {
    let request_id = uuid::Uuid::new_v4().to_string();
    gent_protocol::write_json_frame(
        stream,
        &WorkspaceGitFrame::ResolveIdRequest {
            request_id: request_id.clone(),
            workspace_id,
        },
    )
    .await?;
    let raw: Value = crate::local_ipc::read_reply(stream).await?;
    match serde_json::from_value(raw)? {
        WorkspaceGitFrame::Resolved {
            request_id: reply,
            canonical_path,
            ..
        } if reply == request_id => Ok(canonical_path),
        _ => Err("gentd did not resolve the workspace".into()),
    }
}

pub(crate) async fn status(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    directory: String,
) -> Result<Option<WorkspaceGitStatus>, Box<dyn std::error::Error>> {
    let (mut stream, capabilities) = connect_and_negotiate(data_dir, no_autostart).await?;
    if !supports(&capabilities) {
        return Ok(None);
    }
    match exchange(&mut stream, directory, WorkspaceGitOperation::Status).await? {
        WorkspaceGitFrame::GitReply {
            result: WorkspaceGitResult::Status { status },
            ..
        } => Ok(status),
        WorkspaceGitFrame::GitFailed { code, message, .. } => {
            Err(CliError::daemon(code.as_str(), message).into())
        }
        _ => Err("gentd did not return workspace Git status".into()),
    }
}

fn supports(capabilities: &gent_types::CapabilitySet) -> bool {
    capabilities
        .0
        .iter()
        .any(|value| value == WORKSPACE_GIT_CAPABILITY)
}

async fn exchange(
    stream: &mut LocalStream,
    directory: String,
    operation: WorkspaceGitOperation,
) -> Result<WorkspaceGitFrame, Box<dyn std::error::Error>> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let frame = WorkspaceGitFrame::GitRequest {
        request_id: request_id.clone(),
        directory,
        operation,
    };
    gent_protocol::write_json_frame(stream, &frame).await?;
    let raw: Value = crate::local_ipc::read_reply(stream).await?;
    let reply: WorkspaceGitFrame = serde_json::from_value(raw)
        .map_err(|_| "gentd returned an unrecognized workspace Git reply")?;
    match &reply {
        WorkspaceGitFrame::GitReply {
            request_id: reply_id,
            ..
        }
        | WorkspaceGitFrame::GitFailed {
            request_id: reply_id,
            ..
        } if *reply_id == request_id => Ok(reply),
        _ => Err("gentd returned an uncorrelated workspace Git reply".into()),
    }
}

#[cfg(all(test, unix))]
#[path = "workspace_git_cli_tests.rs"]
mod tests;
