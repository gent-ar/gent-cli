use std::process::Command;

use crate::interrupt::{ProcessTreeError, ProcessTreeSignal};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ownership {
    Tree,
    Program,
}

impl Ownership {
    pub(super) fn signal(
        self,
        pid: u32,
        signal: ProcessTreeSignal,
    ) -> Result<(), ProcessTreeError> {
        let pid = i32::try_from(pid)
            .map_err(|_| ProcessTreeError::Failed("provider process id overflowed".into()))?;
        match self {
            Self::Tree => signal_process_tree(pid, signal),
            Self::Program => signal_program(pid, signal),
        }
    }
}

#[cfg(unix)]
pub fn configure_process_tree(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
}

#[cfg(not(unix))]
pub fn configure_process_tree(_: &mut Command) {}

#[cfg(unix)]
pub fn signal_process_tree(pid: i32, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    super::groups::signal_tree(pid, signal)
}

#[cfg(windows)]
pub fn signal_process_tree(pid: i32, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    super::windows::signal_tree(pid, signal)
}

#[cfg(unix)]
fn signal_program(pid: i32, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    super::groups::kill(super::groups::signal_name(signal), &[pid])
}

#[cfg(windows)]
fn signal_program(pid: i32, _: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    super::windows::terminate(pid.unsigned_abs())
}

#[cfg(not(any(unix, windows)))]
pub fn signal_process_tree(_: i32, _: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    Err(ProcessTreeError::Failed(
        "process-tree signaling is not implemented on this platform".into(),
    ))
}

#[cfg(not(any(unix, windows)))]
fn signal_program(pid: i32, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    signal_process_tree(pid, signal)
}
