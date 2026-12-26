use std::path::Path;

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

#[path = "agent_chat_checkpoint_recording.rs"]
mod recording;
pub(crate) use recording::recording;

pub(crate) const MAX_RETAINED_CHECKPOINTS: usize = 50;

type Captured = Result<Option<String>, String>;
type Staged = Result<Option<checkpoints::Staged>, String>;

#[derive(Clone, Debug)]
pub(crate) struct TurnBoundary<'a> {
    pub(crate) host_epoch: HostEpoch,
    pub(crate) conversation_id: &'a str,
    pub(crate) run_id: &'a str,
    pub(crate) turn_id: &'a str,
    pub(crate) workspace: &'a str,
    pub(crate) boundary: AgentChatCheckpointBoundary,
    pub(crate) during_turn_id: Option<&'a str>,
}

pub(crate) fn record_turn_end(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
) -> Option<String> {
    let id = checkpoint_id(boundary.turn_id, boundary.boundary);
    if let Ok(Some(recorded)) = ledger.checkpoint_commit(&id) {
        return recorded;
    }
    let captured = capture(boundary.workspace);
    let _recording = recording(boundary.conversation_id);
    record(ledger, boundary, &captured)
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
    commit(&stage(workspace))
}

fn stage(workspace: &str) -> Staged {
    checkpoints::stage(Path::new(workspace)).map_err(|failure| failure.message)
}

fn commit(staged: &Staged) -> Captured {
    staged
        .as_ref()
        .map_err(Clone::clone)?
        .as_ref()
        .map(checkpoints::Staged::commit)
        .transpose()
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
            during_turn_id: boundary.during_turn_id.map(str::to_owned),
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
            .map_err(|error| format!("{reason}; its notice was not saved: {error}"))?;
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
