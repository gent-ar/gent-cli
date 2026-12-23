use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Condvar, Mutex, PoisonError};

use gent_git::checkpoints;
use gent_git::workspace_changes::changes_between;
use gent_ports::{AgentChatCheckpointLedger, LedgerError};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatRunId,
    AgentChatTurnCheckpointCapture, HostEpoch,
};
use sha2::{Digest, Sha256};

use crate::startup::unix_millis;

#[path = "agent_chat_checkpoint_dispatch.rs"]
mod dispatch;
pub(crate) use dispatch::LaunchSnapshots;
use dispatch::record_dispatch;

pub(crate) const MAX_RETAINED_CHECKPOINTS: usize = 50;

type Captured = Result<Option<String>, String>;

#[derive(Debug, Default)]
pub(crate) struct PromptSnapshots {
    pub(crate) baseline: Option<String>,
    turn_start: Option<TurnStart>,
}

#[derive(Debug)]
struct TurnStart {
    conversation_id: String,
    workspace: String,
    captured: Captured,
}

#[derive(Clone, Debug)]
pub(crate) struct TurnBoundary<'a> {
    pub(crate) host_epoch: HostEpoch,
    pub(crate) conversation_id: &'a str,
    pub(crate) run_id: &'a str,
    pub(crate) turn_id: &'a str,
    pub(crate) workspace: &'a str,
    pub(crate) boundary: AgentChatCheckpointBoundary,
}

impl PromptSnapshots {
    pub(crate) fn prepare(
        ledger: &SqliteLedger,
        conversation_id: &str,
    ) -> Result<Self, LedgerError> {
        let Some(workspace) = ledger.conversation_workspace_path(conversation_id)? else {
            return Ok(Self::default());
        };
        let needs_baseline = !ledger.has_workspace_baseline(conversation_id)?;
        let idle = !ledger.conversation_has_open_turn(conversation_id)?;
        if !needs_baseline && !idle {
            return Ok(Self::default());
        }
        let captured = capture(&workspace);
        Ok(Self {
            baseline: captured.clone().ok().flatten().filter(|_| needs_baseline),
            turn_start: idle.then(|| TurnStart {
                conversation_id: conversation_id.to_owned(),
                workspace,
                captured,
            }),
        })
    }

    pub(crate) fn record_turn_start(
        &self,
        ledger: &SqliteLedger,
        host_epoch: HostEpoch,
        conversation_id: &AgentChatConversationId,
        run_id: &AgentChatRunId,
        turn_id: &str,
    ) {
        let Some(start) = self
            .turn_start
            .as_ref()
            .filter(|start| start.conversation_id == conversation_id.0)
        else {
            return;
        };
        record_dispatch(
            ledger,
            &TurnBoundary {
                host_epoch,
                conversation_id: &conversation_id.0,
                run_id: &run_id.0,
                turn_id,
                workspace: &start.workspace,
                boundary: AgentChatCheckpointBoundary::TurnStart,
            },
            &start.captured,
        );
    }
}

pub(crate) fn record_turn_end(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
) -> Option<String> {
    let id = checkpoint_id(boundary.turn_id, boundary.boundary);
    match ledger.checkpoint_commit(&id) {
        Ok(Some(recorded)) => recorded,
        _ => record(ledger, boundary, &capture(boundary.workspace)),
    }
}

pub(crate) fn discard_all(ledger: &SqliteLedger, conversation_id: &str) {
    let _recording = recording(conversation_id);
    let discarded = ledger
        .checkpoint_repository_paths(conversation_id)
        .and_then(|paths| Ok((paths, ledger.list_file_checkpoints(conversation_id)?)));
    match discarded {
        Ok((paths, checkpoints)) => {
            let Some(workspace) = paths.iter().map(Path::new).find(|path| path.is_dir()) else {
                return;
            };
            for checkpoint in checkpoints.iter().filter(|saved| saved.files_available) {
                discard(workspace, &checkpoint.checkpoint_id);
            }
        }
        Err(error) => {
            eprintln!("checkpoints of removed conversation {conversation_id} were kept: {error}");
        }
    }
}

fn capture(workspace: &str) -> Captured {
    checkpoints::capture(Path::new(workspace))
        .map(|snapshot| snapshot.map(|snapshot| snapshot.commit))
        .map_err(|failure| failure.message)
}

fn record(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
    captured: &Captured,
) -> Option<String> {
    record_boundary(ledger, boundary, captured).unwrap_or_else(|error| {
        eprintln!(
            "{} checkpoint for {} was not recorded: {error}",
            boundary.boundary.as_str(),
            boundary.turn_id
        );
        None
    })
}

fn record_boundary(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
    captured: &Captured,
) -> Captured {
    let _recording = recording(boundary.conversation_id);
    let text = |error: LedgerError| error.to_string();
    let checkpoint_id = checkpoint_id(boundary.turn_id, boundary.boundary);
    if let Some(recorded) = ledger.checkpoint_commit(&checkpoint_id).map_err(text)? {
        return Ok(recorded);
    }
    if ledger
        .conversation_removed(boundary.conversation_id)
        .map_err(text)?
    {
        return captured.clone();
    }
    let workspace = Path::new(boundary.workspace);
    let kept = captured.clone().and_then(|commit| {
        if let Some(commit) = &commit {
            checkpoints::keep(workspace, &checkpoint_id, commit)
                .map_err(|failure| failure.message)?;
        }
        Ok(commit)
    });
    let commit = kept.clone().ok().flatten();
    save(
        ledger,
        workspace,
        AgentChatTurnCheckpointCapture {
            checkpoint_id,
            host_epoch: boundary.host_epoch,
            conversation_id: AgentChatConversationId(boundary.conversation_id.to_owned()),
            run_id: AgentChatRunId(boundary.run_id.to_owned()),
            turn_id: Some(boundary.turn_id.to_owned()),
            boundary: boundary.boundary,
            restoring_checkpoint_id: None,
            commit: commit.clone(),
            changed_files: Vec::new(),
            changed_files_truncated: false,
            created_at_unix_ms: unix_millis(),
        },
    )?;
    if let Err(reason) = kept {
        ledger
            .record_checkpoint_failure(boundary.turn_id, &reason)
            .map_err(text)?;
    }
    Ok(commit)
}

pub(crate) fn save(
    ledger: &SqliteLedger,
    workspace: &Path,
    mut capture: AgentChatTurnCheckpointCapture,
) -> Result<(), String> {
    let previous = ledger
        .latest_checkpoint_commit(&capture.conversation_id.0)
        .map_err(|error| error.to_string())?;
    if let (Some(previous), Some(commit)) = (&previous, &capture.commit)
        && previous != commit
    {
        match changes_between(workspace, previous, commit) {
            Ok(changes) => {
                capture.changed_files = changes.files;
                capture.changed_files_truncated = changes.truncated;
            }
            Err(failure) => eprintln!("checkpoint changes were not read: {}", failure.message),
        }
    }
    match ledger.save_turn_checkpoint(&capture, MAX_RETAINED_CHECKPOINTS) {
        Ok(saved) => {
            for evicted in &saved.evicted_checkpoint_ids {
                discard(workspace, evicted);
            }
            Ok(())
        }
        Err(error) => {
            if capture.commit.is_some() {
                discard(workspace, &capture.checkpoint_id);
            }
            Err(error.to_string())
        }
    }
}

fn discard(workspace: &Path, checkpoint_id: &str) {
    if let Err(failure) = checkpoints::discard(workspace, checkpoint_id) {
        eprintln!(
            "discarded checkpoint {checkpoint_id} kept its reference: {}",
            failure.message
        );
    }
}

pub(crate) struct Recording(String);

pub(crate) fn recording(conversation_id: &str) -> Recording {
    let mut busy = recorded();
    while !busy.insert(conversation_id.to_owned()) {
        busy = RECORDING
            .1
            .wait(busy)
            .unwrap_or_else(PoisonError::into_inner);
    }
    Recording(conversation_id.to_owned())
}

static RECORDING: (Mutex<BTreeSet<String>>, Condvar) =
    (Mutex::new(BTreeSet::new()), Condvar::new());

fn recorded() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    RECORDING.0.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Recording {
    fn drop(&mut self) {
        recorded().remove(&self.0);
        RECORDING.1.notify_all();
    }
}

pub(crate) fn checkpoint_id(scope: &str, boundary: AgentChatCheckpointBoundary) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-checkpoint-v2\0");
    digest.update(scope.as_bytes());
    digest.update([0]);
    digest.update(boundary.as_str().as_bytes());
    format!("checkpoint-{:x}", digest.finalize())
}

#[cfg(test)]
#[path = "agent_chat_checkpoints_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "agent_chat_checkpoint_support_tests.rs"]
pub(crate) mod support;

#[cfg(test)]
#[path = "agent_chat_checkpoint_restore_tests.rs"]
mod restore_tests;

#[cfg(test)]
#[path = "agent_chat_checkpoint_dispatch_tests.rs"]
mod dispatch_tests;
