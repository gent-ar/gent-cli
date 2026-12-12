use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gent_drivers::interrupt::ProcessTreeSignal;
use gent_drivers::process::{configure_process_tree, signal_process_tree};
use gent_store::{SqliteLedger, UserCommandEnd};
use gent_types::WorkPhase;

pub(crate) const OUTPUT_TAIL_BYTES: usize = 64 * 1024;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const PIPE_GRACE: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
pub(crate) struct UserCommands {
    running: Arc<Mutex<HashMap<String, Running>>>,
}

#[derive(Clone)]
struct Running {
    pid: u32,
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
        let mut child = match spawn(&launch) {
            Ok(child) => child,
            Err(error) => {
                record_end(
                    &ledger,
                    &launch,
                    UserCommandEnd {
                        phase: WorkPhase::Failed,
                        exit_code: None,
                        output: format!("The command could not start: {error}"),
                        total_output_bytes: 0,
                    },
                );
                return;
            }
        };
        let stop_requested = Arc::new(AtomicBool::new(false));
        self.lock().insert(
            launch.command_id.clone(),
            Running {
                pid: child.id(),
                stop_requested: Arc::clone(&stop_requested),
            },
        );
        let output = Arc::new(Mutex::new(Output::default()));
        let readers = [
            child.stdout.take().map(|pipe| read_into(pipe, &output)),
            child.stderr.take().map(|pipe| read_into(pipe, &output)),
        ];
        let running = Arc::clone(&self.running);
        thread::spawn(move || {
            let status = supervise(&ledger, &launch, &mut child, &output);
            let grace = Instant::now();
            while readers.iter().flatten().any(|reader| !reader.is_finished())
                && grace.elapsed() < PIPE_GRACE
            {
                thread::sleep(POLL_INTERVAL);
            }
            let stopped = stop_requested.load(Ordering::SeqCst);
            let finished = lock(&output).finish();
            record_end(&ledger, &launch, end(status, stopped, finished));
            lock(&running).remove(&launch.command_id);
        });
    }

    pub(crate) fn stop(&self, command_id: &str) {
        let Some(running) = self.lock().get(command_id).cloned() else {
            return;
        };
        running.stop_requested.store(true, Ordering::SeqCst);
        if let Ok(pid) = i32::try_from(running.pid) {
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
    command.spawn()
}

#[cfg(windows)]
fn shell(line: &str) -> Command {
    use std::os::windows::process::CommandExt;

    let mut command = gent_types::hidden_command("cmd");
    command.arg("/C").raw_arg(line);
    command
}

#[cfg(not(windows))]
fn shell(line: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(line);
    command
}

fn supervise(
    ledger: &SqliteLedger,
    launch: &UserCommandLaunch,
    child: &mut Child,
    output: &Mutex<Output>,
) -> Option<ExitStatus> {
    let mut ordinal = 0;
    let mut flushed = Instant::now();
    loop {
        let status = child.try_wait();
        if flushed.elapsed() >= FLUSH_INTERVAL || !matches!(status, Ok(None)) {
            flushed = Instant::now();
            let text = lock(output).take_pending();
            if !text.is_empty() {
                ordinal += 1;
                if let Err(error) = ledger.record_user_command_output(
                    &launch.conversation_id,
                    &launch.command_id,
                    ordinal,
                    &text,
                ) {
                    eprintln!(
                        "output of user command {} was not recorded: {error}",
                        launch.command_id
                    );
                }
            }
        }
        match status {
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Ok(Some(status)) => return Some(status),
            Err(_) => return None,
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

#[derive(Default)]
pub(crate) struct Output {
    tail: Vec<u8>,
    pending: Vec<u8>,
    total: u64,
}

impl Output {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        append_bounded(&mut self.tail, bytes);
        append_bounded(&mut self.pending, bytes);
    }

    pub(crate) fn take_pending(&mut self) -> String {
        let complete = complete_prefix(&self.pending);
        let text = decode_tail(&self.pending[..complete]);
        self.pending.drain(..complete);
        text
    }

    pub(crate) fn finish(&mut self) -> (String, u64) {
        (decode_tail(&self.tail), self.total)
    }
}

fn append_bounded(buffer: &mut Vec<u8>, bytes: &[u8]) {
    buffer.extend_from_slice(bytes);
    if buffer.len() > OUTPUT_TAIL_BYTES {
        buffer.drain(..buffer.len() - OUTPUT_TAIL_BYTES);
    }
}

fn complete_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => bytes.len(),
    }
}

fn decode_tail(bytes: &[u8]) -> String {
    let start = bytes
        .iter()
        .take(4)
        .position(|byte| byte & 0b1100_0000 != 0b1000_0000)
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[path = "user_command_runner_tests.rs"]
mod tests;
