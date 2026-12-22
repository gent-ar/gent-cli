use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use gent_git::Repository;
use gent_protocol::{WorkspaceGitFrame, read_json_frame, write_json_frame};
use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitStatus};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
};

use crate::{transport::write_error, workspace_git_api::graph_cache, workspace_git_gate};

#[path = "workspace_git_watch.rs"]
mod directory_watch;
use directory_watch::DirectoryWatch;

const SETTLE: Duration = Duration::from_millis(150);

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(crate) async fn serve<S>(stream: S, request_id: String, directory: String) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (events, mut changes) = mpsc::unbounded_channel();
    let mut watch = DirectoryWatch::new(events);
    let mut delivered: Option<Delivered> = None;
    let registration = graph_cache::Registration::new(&directory);
    loop {
        let (repository, mut mutations, status, refs_version, generation) =
            read(PathBuf::from(&directory)).await?;
        registration.observe(repository.as_ref(), refs_version.as_deref(), generation);
        if watch.track(watched(repository.as_ref(), Path::new(&directory))) {
            continue;
        }
        match status {
            Ok(status) if delivered.as_ref() != Some(&(status.clone(), refs_version.clone())) => {
                write_json_frame(
                    &mut writer,
                    &WorkspaceGitFrame::GitStatusChanged {
                        request_id: request_id.clone(),
                        directory: directory.clone(),
                        status: status.clone(),
                        refs_version: refs_version.clone(),
                    },
                )
                .await?;
                delivered = Some((status, refs_version));
            }
            Ok(_) => {}
            Err(failure) => {
                write_json_frame(
                    &mut writer,
                    &WorkspaceGitFrame::GitStatusFailed {
                        request_id: request_id.clone(),
                        directory: directory.clone(),
                        code: failure.code,
                        message: failure.message,
                    },
                )
                .await?;
            }
        }
        loop {
            tokio::select! {
                input = read_json_frame::<_, Value>(&mut reader) => match input {
                    Ok(_) => {
                        write_error(&mut writer, "invalidGitFollowFrame", "only disconnect is valid after gitFollow").await?;
                        return Ok(());
                    }
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(error) => return Err(Box::new(error)),
                },
                Some(mut paths) = changes.recv() => {
                    tokio::time::sleep(SETTLE).await;
                    while let Ok(more) = changes.try_recv() {
                        paths.extend(more);
                    }
                    if relevant(repository.clone(), paths, Path::new(&directory)).await {
                        break;
                    }
                },
                () = changed(mutations.as_mut()) => break,
            }
        }
    }
}

type Delivered = (Option<WorkspaceGitStatus>, Option<String>);

type Snapshot = (
    Option<Repository>,
    Option<watch::Receiver<u64>>,
    Result<Option<WorkspaceGitStatus>, WorkspaceGitFailure>,
    Option<String>,
    u64,
);

async fn read(directory: PathBuf) -> Result<Snapshot, Error> {
    Ok(
        tokio::task::spawn_blocking(move || match Repository::open(&directory) {
            Ok(Some(repository)) => {
                let mutations = workspace_git_gate::gate(repository.root()).changes();
                let generation = *mutations.borrow();
                let status = workspace_git_gate::status(&repository).map(Some);
                let refs_version = gent_git::refs_version(&repository).ok();
                gent_git::prepare_graph(&repository);
                (
                    Some(repository),
                    Some(mutations),
                    status,
                    refs_version,
                    generation,
                )
            }
            Ok(None) => (None, None, Ok(None), None, 0),
            Err(failure) if failure.code == WorkspaceGitErrorCode::InvalidPath => {
                (None, None, Ok(None), None, 0)
            }
            Err(failure) => (None, None, Err(failure), None, 0),
        })
        .await?,
    )
}

fn watched(repository: Option<&Repository>, directory: &Path) -> Vec<PathBuf> {
    match repository {
        Some(repository) => repository.watched_directories(),
        None if directory.is_dir() => vec![gent_git::native(directory)],
        None => Vec::new(),
    }
}

async fn relevant(repository: Option<Repository>, paths: Vec<PathBuf>, directory: &Path) -> bool {
    let Some(repository) = repository else {
        return paths.iter().any(|path| {
            !directory.is_dir()
                || path
                    .components()
                    .any(|component| component.as_os_str() == ".git")
        });
    };
    tokio::task::spawn_blocking(move || {
        let paths = paths.iter().map(PathBuf::as_path).collect::<Vec<_>>();
        gent_git::changes_status(&repository, &paths).unwrap_or(true)
    })
    .await
    .unwrap_or(true)
}

async fn changed(receiver: Option<&mut watch::Receiver<u64>>) {
    match receiver {
        Some(receiver) => {
            if receiver.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
#[path = "workspace_git_follow_tests.rs"]
mod tests;
