use std::io::Read;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DRAIN_POLL: Duration = Duration::from_millis(2);
const STDOUT_QUEUE_CHUNKS: usize = 16;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CapturedStream {
    pub bytes: Vec<u8>,
    pub discarded_bytes: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProcessOutput {
    pub stdout: CapturedStream,
    pub stderr: CapturedStream,
}

#[derive(Debug)]
pub(crate) struct ProcessStreams {
    output: Arc<Mutex<ProcessOutput>>,
    stdout: Mutex<Receiver<Vec<u8>>>,
    readers: Mutex<Vec<JoinHandle<()>>>,
}

impl ProcessStreams {
    pub(crate) fn new(
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
        output_limit: usize,
    ) -> Self {
        let output = Arc::new(Mutex::new(ProcessOutput::default()));
        let (sender, receiver) = sync_channel(STDOUT_QUEUE_CHUNKS);
        let readers = vec![
            start_reader(
                stdout,
                &output,
                output_limit,
                StreamKind::Stdout,
                Some(sender),
            ),
            start_reader(stderr, &output, output_limit, StreamKind::Stderr, None),
        ];
        Self {
            output,
            stdout: Mutex::new(receiver),
            readers: Mutex::new(readers),
        }
    }

    #[must_use]
    pub(crate) fn output(&self) -> ProcessOutput {
        recover_lock(&self.output).clone()
    }

    pub(crate) fn complete_output(&self, window: Duration) -> ProcessOutput {
        let deadline = Instant::now() + window;
        loop {
            let complete = recover_lock(&self.readers)
                .iter()
                .all(JoinHandle::is_finished);
            while self.next_stdout_chunk().is_some() {}
            if complete || Instant::now() >= deadline {
                return self.output();
            }
            thread::sleep(DRAIN_POLL);
        }
    }

    #[must_use]
    pub(crate) fn next_stdout_chunk(&self) -> Option<Vec<u8>> {
        recover_lock(&self.stdout).try_recv().ok()
    }

    pub(crate) fn join_after_tree_exit(&self) {
        while recover_lock(&self.stdout).recv().is_ok() {}
        for reader in recover_lock(&self.readers).drain(..) {
            let _ = reader.join();
        }
    }
}

impl crate::process::SystemProcess {
    #[must_use]
    pub fn complete_output(&self, window: Duration) -> ProcessOutput {
        self.streams.complete_output(window)
    }
}

#[derive(Clone, Copy)]
enum StreamKind {
    Stdout,
    Stderr,
}

fn start_reader(
    reader: impl Read + Send + 'static,
    output: &Arc<Mutex<ProcessOutput>>,
    limit: usize,
    stream: StreamKind,
    sender: Option<SyncSender<Vec<u8>>>,
) -> JoinHandle<()> {
    let output = Arc::clone(output);
    thread::spawn(move || {
        read_bounded(reader, &output, limit, stream, sender.as_ref());
        drop(sender);
        crate::provider_activity::signal();
    })
}

fn read_bounded(
    mut reader: impl Read,
    output: &Arc<Mutex<ProcessOutput>>,
    limit: usize,
    stream: StreamKind,
    sender: Option<&SyncSender<Vec<u8>>>,
) {
    let mut buffer = [0_u8; crate::output_pump::MAX_OUTPUT_CHUNK_BYTES];
    while let Ok(read) = reader.read(&mut buffer) {
        if read == 0 {
            return;
        }
        let chunk = &buffer[..read];
        append(&mut recover_lock(output), chunk, limit, stream);
        if let Some(sender) = &sender {
            if sender.send(chunk.to_vec()).is_err() {
                return;
            }
            crate::provider_activity::signal();
        }
    }
}

fn append(output: &mut ProcessOutput, chunk: &[u8], limit: usize, stream: StreamKind) {
    let target = match stream {
        StreamKind::Stdout => &mut output.stdout,
        StreamKind::Stderr => &mut output.stderr,
    };
    let accepted = limit.saturating_sub(target.bytes.len()).min(chunk.len());
    target.bytes.extend_from_slice(&chunk[..accepted]);
    target.discarded_bytes += chunk.len() - accepted;
}

fn recover_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Late(bool);

    impl Read for Late {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return Ok(0);
            }
            thread::sleep(Duration::from_millis(100));
            buffer[..4].copy_from_slice(b"late");
            Ok(4)
        }
    }

    #[test]
    fn complete_output_includes_what_the_readers_had_not_read_yet() {
        let streams = ProcessStreams::new(Late(false), Late(false), 64);
        assert!(streams.output().stdout.bytes.is_empty());
        let output = streams.complete_output(Duration::from_secs(10));
        assert_eq!(output.stdout.bytes, b"late");
        assert_eq!(output.stderr.bytes, b"late");
    }

    #[test]
    fn complete_output_does_not_wait_past_its_window() {
        let streams = ProcessStreams::new(Late(false), Late(false), 64);
        assert_eq!(
            streams.complete_output(Duration::ZERO),
            ProcessOutput::default()
        );
    }
}
