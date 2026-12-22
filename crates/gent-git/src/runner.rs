use std::{
    ffi::OsString,
    io::{Read, Write},
    path::Path,
    process::{Child, Stdio},
    sync::mpsc,
    time::Duration,
};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::classify::classify;

const LOCAL_DEADLINE: Duration = Duration::from_secs(30);
const LONG_DEADLINE: Duration = Duration::from_secs(600);
const DEFAULT_LIMIT: usize = 32 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    pub(crate) truncated: bool,
}

impl Output {
    pub(crate) fn text(&self) -> Result<&str, WorkspaceGitFailure> {
        std::str::from_utf8(&self.stdout).map_err(|_| {
            WorkspaceGitFailure::new(WorkspaceGitErrorCode::GitFailed, "git returned non-UTF-8")
        })
    }
}

#[derive(Debug)]
pub(crate) struct Git {
    args: Vec<OsString>,
    env: Vec<(&'static str, OsString)>,
    stdin: Option<Vec<u8>>,
    limit: usize,
}

pub(crate) fn git<I, S>(args: I) -> Git
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    Git {
        args: args.into_iter().map(Into::into).collect(),
        env: Vec::new(),
        stdin: None,
        limit: DEFAULT_LIMIT,
    }
}

impl Git {
    pub(crate) fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub(crate) fn env(mut self, key: &'static str, value: impl Into<OsString>) -> Self {
        self.env.push((key, value.into()));
        self
    }

    pub(crate) fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    pub(crate) const fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    pub(crate) fn succeed(self, directory: &Path) -> Result<Output, WorkspaceGitFailure> {
        let output = self.run(directory)?;
        if output.success || output.truncated {
            return Ok(output);
        }
        Err(classify(
            &output.stderr,
            &String::from_utf8_lossy(&output.stdout),
        ))
    }

    pub(crate) fn run(self, directory: &Path) -> Result<Output, WorkspaceGitFailure> {
        let mut command = gent_types::hidden_command("git");
        command
            .args(&self.args)
            .current_dir(directory)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("LC_ALL", "C")
            .env("LANGUAGE", "C")
            .stdin(if self.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &self.env {
            command.env(key, value);
        }
        crate::process_tree::own(&mut command);
        let mut child = command.spawn().map_err(|error| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitUnavailable,
                format!("git could not be started: {error}"),
            )
        })?;
        if let (Some(input), Some(mut pipe)) = (self.stdin, child.stdin.take()) {
            std::thread::spawn(move || {
                let _ = pipe.write_all(&input);
            });
        }
        collect(&mut child, deadline(&self.args), self.limit)
    }
}

fn collect(
    child: &mut Child,
    deadline: Duration,
    limit: usize,
) -> Result<Output, WorkspaceGitFailure> {
    let unavailable = || {
        WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::GitUnavailable,
            "git pipes are closed",
        )
    };
    let stdout = child.stdout.take().ok_or_else(unavailable)?;
    let stderr = child.stderr.take().ok_or_else(unavailable)?;
    let (sender, received) = mpsc::channel();
    std::thread::spawn(move || sender.send(read_bounded(stdout, limit)));
    let (error_sender, errors) = mpsc::channel();
    std::thread::spawn(move || error_sender.send(read_bounded(stderr, STDERR_LIMIT)));
    let Ok((stdout, truncated)) = received.recv_timeout(deadline) else {
        crate::process_tree::stop(child);
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::TimedOut,
            format!("git did not finish within {} seconds", deadline.as_secs()),
        ));
    };
    if truncated {
        crate::process_tree::stop(child);
    }
    let success = child.wait().map_err(|_| unavailable())?.success();
    let stderr = errors
        .recv_timeout(Duration::from_secs(2))
        .map(|(bytes, _)| bytes)
        .unwrap_or_default();
    Ok(Output {
        success,
        stdout,
        stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
        truncated,
    })
}

fn read_bounded(mut pipe: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut output = Vec::new();
    let mut chunk = [0_u8; 16_384];
    loop {
        let read = match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => return (output, false),
            Ok(read) => read,
        };
        let room = limit - output.len();
        if read > room {
            output.extend_from_slice(&chunk[..room]);
            return (output, true);
        }
        output.extend_from_slice(&chunk[..read]);
    }
}

const LONG_RUNNING: &[&str] = &[
    "add",
    "checkout",
    "cherry-pick",
    "clean",
    "commit",
    "fetch",
    "merge",
    "pull",
    "push",
    "rebase",
    "reset",
    "revert",
    "rm",
    "stash",
    "switch",
    "worktree",
];

#[cfg(test)]
thread_local! {
    pub(crate) static DEADLINE_OVERRIDE: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

fn deadline(args: &[OsString]) -> Duration {
    #[cfg(test)]
    if let Some(deadline) = DEADLINE_OVERRIDE.with(std::cell::Cell::get) {
        return deadline;
    }
    let command = args.first().and_then(|value| value.to_str()).unwrap_or("");
    let listing = args.get(1).and_then(|value| value.to_str()) == Some("list");
    if LONG_RUNNING.contains(&command) && !listing {
        LONG_DEADLINE
    } else {
        LOCAL_DEADLINE
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{LOCAL_DEADLINE, LONG_DEADLINE, deadline};

    fn of(args: &[&str]) -> std::time::Duration {
        deadline(&args.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn hooks_and_worktree_rewrites_get_the_long_deadline_and_reads_stay_short() {
        for long in [
            &["commit", "--file=-"][..],
            &["switch", "main"],
            &["stash", "push"],
            &["worktree", "add", "x"],
            &["merge", "x"],
            &["fetch"],
        ] {
            assert_eq!(of(long), LONG_DEADLINE, "{long:?}");
        }
        for short in [
            &["status"][..],
            &["stash", "list"],
            &["worktree", "list"],
            &["log"],
            &["rev-parse"],
        ] {
            assert_eq!(of(short), LOCAL_DEADLINE, "{short:?}");
        }
    }
}
