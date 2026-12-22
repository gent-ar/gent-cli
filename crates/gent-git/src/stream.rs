use std::{
    io::{self, BufRead, BufReader},
    path::Path,
    sync::mpsc,
    time::Instant,
};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{
    classify::classify,
    runner::{Git, STDERR_LIMIT, read_bounded},
};

pub(crate) fn records(
    git: Git,
    directory: &Path,
    mut each: impl FnMut(&[u8]) -> bool,
) -> Result<(), WorkspaceGitFailure> {
    let (mut child, deadline) = git.spawn(directory)?;
    let closed = || {
        WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::GitUnavailable,
            "git pipes are closed",
        )
    };
    let stdout = child.stdout.take().ok_or_else(closed)?;
    let stderr = child.stderr.take().ok_or_else(closed)?;
    let errors = std::thread::spawn(move || read_bounded(stderr, STDERR_LIMIT).0);
    let (sender, received) = mpsc::sync_channel::<io::Result<Vec<u8>>>(256);
    std::thread::spawn(move || {
        for record in BufReader::new(stdout).split(0) {
            if sender.send(record).is_err() {
                return;
            }
        }
    });
    let ends = Instant::now() + deadline;
    loop {
        let remaining = ends.saturating_duration_since(Instant::now());
        match received.recv_timeout(remaining) {
            Ok(Ok(record)) => {
                if !each(&record) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(());
                }
            }
            Ok(Err(_)) => {
                crate::process_tree::stop(&mut child);
                return Err(closed());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                crate::process_tree::stop(&mut child);
                return Err(WorkspaceGitFailure::new(
                    WorkspaceGitErrorCode::TimedOut,
                    format!("git did not finish within {} seconds", deadline.as_secs()),
                ));
            }
        }
    }
    let success = child.wait().map_err(|_| closed())?.success();
    let stderr = errors.join().unwrap_or_default();
    if success {
        return Ok(());
    }
    Err(classify(String::from_utf8_lossy(&stderr).trim(), ""))
}
