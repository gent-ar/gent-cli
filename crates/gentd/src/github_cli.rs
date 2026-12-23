use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use gent_git::process_tree;

use super::github_repository::without_credentials;

const DEADLINE: Duration = Duration::from_secs(120);
const SSH_DEADLINE: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
const SIGN_IN_EXIT_CODE: i32 = 4;
const PROGRAM: &str = if cfg!(windows) { "gh.exe" } else { "gh" };
const SSH: &str = if cfg!(windows) { "ssh.exe" } else { "ssh" };
const USUAL_DIRECTORIES: &[&str] = if cfg!(windows) {
    &[
        "C:\\Program Files\\GitHub CLI",
        "C:\\Program Files (x86)\\GitHub CLI",
        "C:\\Windows\\System32\\OpenSSH",
        "C:\\Program Files\\Git\\usr\\bin",
    ]
} else {
    &[
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
        "/usr/bin",
        "/snap/bin",
    ]
};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum GithubError {
    Missing,
    SignedOut,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) enum GithubCli {
    #[default]
    Installed,
    #[cfg(test)]
    At(PathBuf),
}

impl GithubCli {
    fn program(&self, name: &str) -> Result<PathBuf, GithubError> {
        match self {
            Self::Installed => {
                let path = std::env::var_os("PATH").unwrap_or_default();
                std::env::split_paths(&path)
                    .filter(|directory| directory.is_absolute())
                    .chain(USUAL_DIRECTORIES.iter().map(PathBuf::from))
                    .map(|directory| directory.join(name))
                    .find(|program| program.is_file())
            }
            #[cfg(test)]
            Self::At(directory) => Some(directory.join(name.replace(".exe", ".cmd")))
                .filter(|program| program.is_file()),
        }
        .ok_or(GithubError::Missing)
    }

    pub(crate) fn ssh_host(&self, host: &str) -> Option<String> {
        let program = self.program(SSH).ok()?;
        let arguments = ["-G", "--", host].map(str::to_owned);
        let answer = answered(&program, &arguments, "", SSH_DEADLINE).ok()?;
        answer
            .status
            .success()
            .then(|| {
                answer
                    .output
                    .lines()
                    .find_map(|line| line.strip_prefix("hostname "))
                    .map(|host| host.trim().to_owned())
            })
            .flatten()
    }

    pub(crate) fn run(&self, arguments: &[String], input: &str) -> Result<String, GithubError> {
        let answer = answered(&self.program(PROGRAM)?, arguments, input, DEADLINE)?;
        if answer.status.success() {
            return Ok(answer.output);
        }
        if answer.status.code() == Some(SIGN_IN_EXIT_CODE)
            || answer.errors.contains("gh auth login")
        {
            return Err(GithubError::SignedOut);
        }
        let message = without_credentials(answer.errors.trim());
        Err(GithubError::Failed(if message.is_empty() {
            format!("gh ended with {}", answer.status)
        } else {
            message
        }))
    }
}

struct Answered {
    status: ExitStatus,
    output: String,
    errors: String,
}

fn answered(
    program: &Path,
    arguments: &[String],
    input: &str,
    deadline: Duration,
) -> Result<Answered, GithubError> {
    let failed = |error: std::io::Error| GithubError::Failed(error.to_string());
    let outside_repositories = tempfile::Builder::new()
        .prefix("gent-gh-")
        .tempdir()
        .map_err(failed)?;
    let mut command = gent_types::hidden_command(program);
    command
        .args(arguments)
        .current_dir(outside_repositories.path())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_SPINNER_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("NO_COLOR", "1")
        .env_remove("GH_REPO")
        .env_remove("GH_DEBUG")
        .env_remove("GH_FORCE_TTY")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process_tree::own(&mut command);
    let mut child = command.spawn().map_err(failed)?;
    let output = collected(child.stdout.take());
    let errors = collected(child.stderr.take());
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_owned();
        thread::spawn(move || stdin.write_all(input.as_bytes()));
    }
    let status = finished(&mut child, deadline)?;
    let read = |pipe: &mpsc::Receiver<String>| {
        pipe.recv_timeout(Duration::from_secs(5))
            .unwrap_or_default()
    };
    Ok(Answered {
        status,
        output: read(&output),
        errors: read(&errors),
    })
}

fn finished(child: &mut Child, deadline: Duration) -> Result<ExitStatus, GithubError> {
    let deadline = Instant::now() + deadline;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                process_tree::stop(child);
                return Err(GithubError::Failed("gh did not answer in time".into()));
            }
            Err(error) => return Err(GithubError::Failed(error.to_string())),
        }
    }
}

fn collected(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.by_ref().take(MAX_OUTPUT_BYTES).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        }
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

#[cfg(test)]
#[path = "github_cli_tests.rs"]
pub(super) mod tests;
