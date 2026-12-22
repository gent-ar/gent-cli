use std::path::Path;

use gent_git::checkpoints::{self, Snapshot};
use gent_git::workspace_changes::changes_between;
use gent_ports::{AgentChatCheckpointLedger, LedgerError};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatRunId,
    AgentChatTurnCheckpointCapture, HostEpoch,
};
use sha2::{Digest, Sha256};

pub(crate) const MAX_RETAINED_CHECKPOINTS: usize = 50;

#[derive(Debug, Default)]
pub(crate) struct PromptSnapshots {
    pub(crate) baseline: Option<String>,
    turn_start: Option<TurnStart>,
}

#[derive(Debug)]
struct TurnStart {
    conversation_id: String,
    workspace: String,
    commit: Option<String>,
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
        let snapshot = capture(&workspace);
        Ok(Self {
            baseline: needs_baseline
                .then(|| snapshot.as_ref().map(|snapshot| snapshot.tree.clone()))
                .flatten(),
            turn_start: idle.then(|| TurnStart {
                conversation_id: conversation_id.to_owned(),
                workspace,
                commit: snapshot.map(|snapshot| snapshot.commit),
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
        let boundary = TurnBoundary {
            host_epoch,
            conversation_id: &conversation_id.0,
            run_id: &run_id.0,
            turn_id,
            workspace: &start.workspace,
            boundary: AgentChatCheckpointBoundary::TurnStart,
        };
        if let Err(error) = record(ledger, &boundary, start.commit.clone()) {
            eprintln!("turn start checkpoint for {turn_id} was not recorded: {error}");
        }
    }
}

pub(crate) fn record_turn_end(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
) -> Option<Snapshot> {
    let snapshot = capture(boundary.workspace);
    if let Err(error) = record(
        ledger,
        boundary,
        snapshot.as_ref().map(|snapshot| snapshot.commit.clone()),
    ) {
        eprintln!(
            "turn end checkpoint for {} was not recorded: {error}",
            boundary.turn_id
        );
    }
    snapshot
}

fn capture(workspace: &str) -> Option<Snapshot> {
    checkpoints::capture(Path::new(workspace)).unwrap_or_else(|failure| {
        eprintln!(
            "workspace checkpoint of {workspace} failed: {}",
            failure.message
        );
        None
    })
}

fn record(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
    commit: Option<String>,
) -> Result<(), String> {
    let workspace = Path::new(boundary.workspace);
    let previous = ledger
        .latest_checkpoint_commit(boundary.conversation_id)
        .map_err(|error| error.to_string())?;
    let changes = match (&previous, &commit) {
        (Some(previous), Some(commit)) if previous != commit => {
            changes_between(workspace, previous, commit)
                .map_err(|failure| {
                    eprintln!("checkpoint changes were not read: {}", failure.message)
                })
                .ok()
        }
        _ => None,
    };
    let checkpoint_id = checkpoint_id(boundary.turn_id, boundary.boundary);
    let saved = ledger
        .save_turn_checkpoint(
            &AgentChatTurnCheckpointCapture {
                checkpoint_id: checkpoint_id.clone(),
                host_epoch: boundary.host_epoch,
                conversation_id: AgentChatConversationId(boundary.conversation_id.to_owned()),
                run_id: AgentChatRunId(boundary.run_id.to_owned()),
                turn_id: boundary.turn_id.to_owned(),
                boundary: boundary.boundary,
                commit: commit.clone(),
                changed_files_truncated: changes.as_ref().is_some_and(|changes| changes.truncated),
                changed_files: changes.map(|changes| changes.files).unwrap_or_default(),
                created_at_unix_ms: unix_millis(),
            },
            MAX_RETAINED_CHECKPOINTS,
        )
        .map_err(|error| error.to_string())?;
    if let (true, Some(commit)) = (saved.created, &commit) {
        checkpoints::keep(workspace, &checkpoint_id, commit).map_err(|failure| failure.message)?;
    }
    for evicted in saved.evicted_checkpoint_ids {
        if let Err(failure) = checkpoints::discard(workspace, &evicted) {
            eprintln!(
                "evicted checkpoint {evicted} kept its reference: {}",
                failure.message
            );
        }
    }
    Ok(())
}

pub(crate) fn checkpoint_id(turn_id: &str, boundary: AgentChatCheckpointBoundary) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-checkpoint-v2\0");
    digest.update(turn_id.as_bytes());
    digest.update([0]);
    digest.update(boundary.as_str().as_bytes());
    format!("checkpoint-{:x}", digest.finalize())
}

pub(crate) fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "agent_chat_checkpoints_tests.rs"]
mod tests;
