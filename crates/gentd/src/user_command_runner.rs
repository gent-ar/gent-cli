use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gent_drivers::interrupt::ProcessTreeSignal;
use gent_drivers::process::{configure_process_tree, groups, signal_process_tree};
use gent_store::{SqliteLedger, UserCommandEnd};
use gent_types::WorkPhase;

#[path = "user_command_runner_output.rs"]
mod output;
use output::Output;

const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const PIPE_GRACE: Duration = Duration::from_secs(1);
#[cfg(windows)]
const SHELL: &str = "cmd.exe";
#[cfg(not(windows))]
const SHELL: &str = "sh";

#[derive(Clone, Default)]
pub(crate) struct UserCommands {
    running: Arc<Mutex<HashMap<String, Running>>>,
}

#[derive(Clone, Default)]
struct Running {
    pid: Option<u32>,
    stop_requested: Arc<AtomicBool>,
}

pub(crate) struct UserCommandLaunch {
    pub(crate) conversation_id: String,
    pub(crate) command_id: String,
    pub(crate) command: String,
    pub(crate) workspace_path: Option<PathBuf>,
}

impl UserCommands {
    pub(crate) fn run(&self, ledger: SqliteLedger, launch: UserCommandLaunch) {
        let (spawned, stop_requested) = self.register(&launch);
        let mut child = match spawned {
            Ok(child) => child,
            Err(output) => {
                let phase = if stop_requested.load(Ordering::SeqCst) {
                    WorkPhase::Interrupted
                } else {
                    WorkPhase::Failed
                };
                record_end(
                    &ledger,
                    &launch,
                    UserCommandEnd {
                        phase,
                        exit_code: None,
                        output,
                        total_output_bytes: 0,
                    },
                );
                return;
            }
        };
        let output = Arc::new(Mutex::new(Output::default()));
        let readers = [
            child.stdout.take().map(|pipe| read_into(pipe, &output)),
            child.stderr.take().map(|pipe| read_into(pipe, &output)),
        ];
        let running = Arc::clone(&self.running);
        thread::spawn(move || {
            let mut parts = Parts::default();
            let status = supervise(&ledger, &launch, &mut child, &output, &mut parts);
            groups::reaped(child.id());
            let grace = Instant::now();
            while readers.iter().flatten().any(|reader| !reader.is_finished())
                && grace.elapsed() < PIPE_GRACE
            {
                thread::sleep(POLL_INTERVAL);
            }
            parts.flush(&ledger, &launch, &output);
            let stopped = stop_requested.load(Ordering::SeqCst);
            let finished = lock(&output).finish();
            record_end(&ledger, &launch, end(status, stopped, finished));
            lock(&running).remove(&launch.command_id);
        });
    }

    fn register(&self, launch: &UserCommandLaunch) -> (Result<Child, String>, Arc<AtomicBool>) {
        let mut running = self.lock();
        let entry = running.entry(launch.command_id.clone()).or_default();
        let stop_requested = Arc::clone(&entry.stop_requested);
        let spawned = if stop_requested.load(Ordering::SeqCst) {
            Err(String::new())
        } else {
            spawn(launch).map_err(|error| format!("The command could not start: {error}"))
        };
        match &spawned {
            Ok(child) => entry.pid = Some(child.id()),
            Err(_) => {
                running.remove(&launch.command_id);
            }
        }
        (spawned, stop_requested)
    }

    pub(crate) fn stop(&self, command_id: &str) {
        let pid = {
            let mut running = self.lock();
            let entry = running.entry(command_id.to_owned()).or_default();
            entry.stop_requested.store(true, Ordering::SeqCst);
            entry.pid
        };
        if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
            let _ = signal_process_tree(pid, ProcessTreeSignal::Kill);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Running>> {
        lock(&self.running)
    }
}

fn spawn(launch: &UserCommandLaunch) -> std::io::Result<Child> {
    let mut command = shell(&launch.command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(workspace) = &launch.workspace_path {
        command.current_dir(workspace);
    }
    configure_process_tree(&mut command);
    let child = command.spawn()?;
    groups::spawned(&child, Path::new(SHELL));
    Ok(child)
}

#[cfg(windows)]
fn shell(line: &str) -> Command {
    use std::os::windows::process::CommandExt;

    let mut command = gent_types::hidden_command(SHELL);
    command
        .args(["/D", "/V:ON", "/S", "/C"])
        .raw_arg("\"chcp 65001 >nul & cmd /S /C \"!GENT_USER_COMMAND!\"\"")
        .env("GENT_USER_COMMAND", line);
    command
}

#[cfg(not(windows))]
fn shell(line: &str) -> Command {
    let mut command = gent_types::hidden_command(SHELL);
    command.arg("-c").arg(line);
    command
}

fn supervise(
    ledger: &SqliteLedger,
    launch: &UserCommandLaunch,
    child: &mut Child,
    output: &Mutex<Output>,
    parts: &mut Parts,
) -> Option<ExitStatus> {
    let mut flushed = Instant::now();
    loop {
        match child.try_wait() {
            Ok(None) => {
                if flushed.elapsed() >= FLUSH_INTERVAL {
                    flushed = Instant::now();
                    parts.flush(ledger, launch, output);
                }
                thread::sleep(POLL_INTERVAL);
            }
            Ok(Some(status)) => return Some(status),
            Err(_) => return None,
        }
    }
}

#[derive(Default)]
struct Parts {
    ordinal: u64,
}

impl Parts {
    fn flush(&mut self, ledger: &SqliteLedger, launch: &UserCommandLaunch, output: &Mutex<Output>) {
        loop {
            let text = lock(output).take_pending();
            if text.is_empty() {
                return;
            }
            self.ordinal += 1;
            if let Err(error) = ledger.record_user_command_output(
                &launch.conversation_id,
                &launch.command_id,
                self.ordinal,
                &text,
            ) {
                eprintln!(
                    "output of user command {} was not recorded: {error}",
                    launch.command_id
                );
            }
        }
    }
}

fn end(
    status: Option<ExitStatus>,
    stopped: bool,
    (output, total): (String, u64),
) -> UserCommandEnd {
    let exit_code = status.and_then(|status| status.code());
    let phase = match (stopped, exit_code) {
        (true, _) => WorkPhase::Interrupted,
        (false, Some(0)) => WorkPhase::Done,
        (false, _) => WorkPhase::Failed,
    };
    UserCommandEnd {
        phase,
        exit_code,
        output,
        total_output_bytes: total,
    }
}

fn record_end(ledger: &SqliteLedger, launch: &UserCommandLaunch, end: UserCommandEnd) {
    if let Err(error) = ledger.end_user_command(&launch.conversation_id, &launch.command_id, end) {
        eprintln!(
            "end of user command {} was not recorded: {error}",
            launch.command_id
        );
    }
}

fn read_into(
    mut pipe: impl Read + Send + 'static,
    output: &Arc<Mutex<Output>>,
) -> thread::JoinHandle<()> {
    let output = Arc::clone(output);
    thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(read) => lock(&output).push(&buffer[..read]),
            }
        }
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[path = "user_command_runner_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "user_command_runner_lifetime_tests.rs"]
mod lifetime_tests;
