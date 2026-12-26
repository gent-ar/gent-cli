#[cfg(unix)]
use std::collections::BTreeSet;
#[cfg(unix)]
use std::process::Stdio;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::{Ownership, SystemProcess};
#[cfg(unix)]
use crate::interrupt::ProcessTreeError;
use crate::interrupt::{ProcessTreeControl, ProcessTreeSignal};

#[path = "process_groups_identity.rs"]
mod identity;
use identity::{identity, still_owned};

const PROGRAM: &str = "program";
static ACTIVE: OnceLock<ProcessGroups> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct ProcessGroups {
    directory: PathBuf,
}

#[derive(Debug)]
pub struct StopRecordedOnExit(ProcessGroups);

impl ProcessGroups {
    pub fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        Ok(Self {
            directory: directory.to_path_buf(),
        })
    }

    pub fn record(&self, pid: u32, executable: &Path, ownership: Ownership) -> io::Result<()> {
        let identity = if cfg!(windows) {
            executable
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
        } else {
            identity(pid)
        };
        fs::write(
            self.record_path(pid, ownership),
            identity.unwrap_or_default(),
        )
    }

    pub fn forget(&self, pid: u32) {
        for ownership in [Ownership::Tree, Ownership::Program] {
            let _ = fs::remove_file(self.record_path(pid, ownership));
        }
    }

    pub fn stop_recorded(&self) -> io::Result<Vec<u32>> {
        let mut stopped = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let path = entry?.path();
            let recorded = fs::read_to_string(&path).unwrap_or_default();
            let ownership = if path.extension().is_some_and(|kind| kind == PROGRAM) {
                Ownership::Program
            } else {
                Ownership::Tree
            };
            let pid = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<u32>().ok());
            if let Some(pid) = pid
                && still_owned(pid, &recorded)
                && ownership.signal(pid, ProcessTreeSignal::Kill).is_ok()
            {
                stopped.push(pid);
            }
            let _ = fs::remove_file(&path);
        }
        stopped.sort_unstable();
        Ok(stopped)
    }

    fn record_path(&self, pid: u32, ownership: Ownership) -> PathBuf {
        self.directory.join(match ownership {
            Ownership::Tree => pid.to_string(),
            Ownership::Program => format!("{pid}.{PROGRAM}"),
        })
    }
}

impl StopRecordedOnExit {
    #[must_use]
    pub const fn new(groups: ProcessGroups) -> Self {
        Self(groups)
    }
}

impl Drop for StopRecordedOnExit {
    fn drop(&mut self) {
        let _ = self.0.stop_recorded();
    }
}

pub fn install(directory: &Path) -> io::Result<(StopRecordedOnExit, Vec<u32>)> {
    let groups = ProcessGroups::open(directory)?;
    let survivors = groups.stop_recorded()?;
    let _ = ACTIVE.set(groups.clone());
    Ok((StopRecordedOnExit::new(groups), survivors))
}

pub fn spawned(child: &std::process::Child, executable: &Path) {
    spawned_as(child, executable, Ownership::Tree);
}

pub(super) fn spawned_as(child: &std::process::Child, executable: &Path, ownership: Ownership) {
    #[cfg(windows)]
    if ownership == Ownership::Tree {
        super::windows::bind_to_daemon(child);
    }
    if let Some(groups) = ACTIVE.get() {
        let _ = groups.record(child.id(), executable, ownership);
    }
}

pub fn reaped(pid: u32) {
    if let Some(groups) = ACTIVE.get() {
        groups.forget(pid);
    }
}

impl Drop for SystemProcess {
    fn drop(&mut self) {
        let status = self.exit.lock();
        if status.is_none() {
            let _ = self.signal_tree(ProcessTreeSignal::Kill);
        }
        drop(status);
        self.settle_exit();
    }
}

#[cfg(unix)]
pub(super) fn signal_tree(group: i32, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
    let name = signal_name(signal);
    let escaped = if signal == ProcessTreeSignal::Kill {
        let _ = kill("STOP", &[-group]);
        frozen_escaped_descendants(group)
    } else {
        escaped_descendants(group)
    };
    let delivered = kill(name, &[-group]);
    if !escaped.is_empty() {
        let _ = kill(name, &escaped);
    }
    delivered
}

#[cfg(unix)]
pub(super) const fn signal_name(signal: ProcessTreeSignal) -> &'static str {
    match signal {
        ProcessTreeSignal::Interrupt => "INT",
        ProcessTreeSignal::Terminate => "TERM",
        ProcessTreeSignal::Kill => "KILL",
    }
}

#[cfg(unix)]
fn frozen_escaped_descendants(group: i32) -> Vec<i32> {
    let mut frozen = BTreeSet::new();
    loop {
        let found = escaped_descendants(group)
            .into_iter()
            .filter(|pid| !frozen.contains(pid))
            .collect::<Vec<_>>();
        if found.is_empty() {
            return frozen.into_iter().collect();
        }
        let _ = kill("STOP", &found);
        frozen.extend(found);
    }
}

#[cfg(unix)]
pub(super) fn kill(signal: &str, targets: &[i32]) -> Result<(), ProcessTreeError> {
    let status = gent_types::hidden_command("/bin/kill")
        .args(["-s", signal, "--"])
        .args(targets.iter().map(ToString::to_string))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| ProcessTreeError::Failed(error.to_string()))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| ProcessTreeError::Failed(format!("kill exited with {status}")))
}

#[cfg(unix)]
fn escaped_descendants(group: i32) -> Vec<i32> {
    let table = process_table();
    let own = i32::try_from(std::process::id()).unwrap_or_default();
    let mut tree = table
        .iter()
        .filter(|entry| entry.pgid == group)
        .map(|entry| entry.pid)
        .collect::<BTreeSet<_>>();
    loop {
        let children = table
            .iter()
            .filter(|entry| tree.contains(&entry.ppid) && !tree.contains(&entry.pid))
            .map(|entry| entry.pid)
            .collect::<Vec<_>>();
        if children.is_empty() {
            break;
        }
        tree.extend(children);
    }
    table
        .iter()
        .filter(|entry| tree.contains(&entry.pid) && entry.pgid != group)
        .map(|entry| entry.pid)
        .filter(|pid| *pid > 1 && *pid != own)
        .collect()
}

#[cfg(unix)]
struct ProcessEntry {
    pid: i32,
    ppid: i32,
    pgid: i32,
}

#[cfg(target_os = "linux")]
fn process_table() -> Vec<ProcessEntry> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse::<i32>().ok()?;
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let fields = stat
                .rsplit_once(')')?
                .1
                .split_whitespace()
                .collect::<Vec<_>>();
            Some(ProcessEntry {
                pid,
                ppid: fields.get(1)?.parse().ok()?,
                pgid: fields.get(2)?.parse().ok()?,
            })
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_table() -> Vec<ProcessEntry> {
    let Ok(output) = gent_types::hidden_command("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(str::parse::<i32>);
            Some(ProcessEntry {
                pid: fields.next()?.ok()?,
                ppid: fields.next()?.ok()?,
                pgid: fields.next()?.ok()?,
            })
        })
        .collect()
}
