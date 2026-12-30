use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gent_ports::{AgentChatCheckpointLedger, LedgerError};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatProvider, AgentChatRunId,
    AgentChatTurnCheckpointCapture, HostEpoch,
};
use sha2::{Digest, Sha256};

use crate::{
    agent_chat_checkpoint_api::file_edits::{FileEdits, changed_files},
    startup::unix_millis,
    workspace_git_gate::occupancy,
};

const MAX_RETAINED_CHECKPOINTS: usize = 50;

pub(crate) fn recording() -> MutexGuard<'static, ()> {
    static RECORDING: Mutex<()> = Mutex::new(());
    RECORDING.lock().unwrap_or_else(PoisonError::into_inner)
}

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

pub(crate) fn record(
    ledger: &SqliteLedger,
    boundary: &TurnBoundary<'_>,
) -> Result<Option<i64>, LedgerError> {
    let _recording = recording();
    let checkpoint_id = checkpoint_id(boundary.turn_id, boundary.boundary);
    let recorded = ledger.checkpoint_position(&checkpoint_id)?;
    if recorded.is_some() || ledger.conversation_removed(boundary.conversation_id)? {
        return Ok(recorded);
    }
    let edits = FileEdits::of(ledger, boundary.conversation_id, boundary.workspace);
    if boundary.boundary == AgentChatCheckpointBoundary::TurnEnd {
        edits.seal()?;
    }
    save(
        ledger,
        &edits,
        AgentChatTurnCheckpointCapture {
            checkpoint_id: checkpoint_id.clone(),
            host_epoch: boundary.host_epoch,
            conversation_id: AgentChatConversationId(boundary.conversation_id.to_owned()),
            run_id: AgentChatRunId(boundary.run_id.to_owned()),
            turn_id: Some(boundary.turn_id.to_owned()),
            boundary: boundary.boundary,
            during_turn_id: boundary.during_turn_id.map(str::to_owned),
            restoring_checkpoint_id: None,
            changed_files: Vec::new(),
            changed_files_truncated: false,
            created_at_unix_ms: unix_millis(),
        },
    )?;
    ledger.checkpoint_position(&checkpoint_id)
}

pub(crate) fn save(
    ledger: &SqliteLedger,
    edits: &FileEdits<'_>,
    mut capture: AgentChatTurnCheckpointCapture,
) -> Result<(), LedgerError> {
    let previous = ledger.latest_checkpoint_position(&capture.conversation_id.0)?;
    (capture.changed_files, capture.changed_files_truncated) =
        changed_files(edits.patches(previous, i64::MAX)?);
    ledger
        .save_turn_checkpoint(&capture, MAX_RETAINED_CHECKPOINTS)
        .map(drop)
}

pub(crate) fn checkpoint_id(scope: &str, boundary: AgentChatCheckpointBoundary) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-checkpoint-v2\0");
    digest.update(scope.as_bytes());
    digest.update([0]);
    digest.update(boundary.as_str().as_bytes());
    format!("checkpoint-{:x}", digest.finalize())
}

#[derive(Clone, Debug)]
pub(crate) struct LaunchCheckpoints {
    ledger: SqliteLedger,
}

impl LaunchCheckpoints {
    pub(crate) fn observer(ledger: SqliteLedger) -> Arc<dyn gent_runtime::PromptLaunchObserver> {
        Arc::new(Self { ledger })
    }

    fn record_launch(&self, message_id: &str) -> Result<(), LedgerError> {
        let Some(turn) = self.ledger.launching_turn_without_checkpoint(message_id)? else {
            return Ok(());
        };
        self.ledger.forget_turn_start(&turn)?;
        let start = TurnBoundary {
            host_epoch: turn.host_epoch,
            conversation_id: &turn.conversation_id,
            run_id: &turn.run_id,
            turn_id: &turn.turn_id,
            workspace: &turn.workspace_path,
            boundary: AgentChatCheckpointBoundary::TurnStart,
            during_turn_id: turn.during_turn_id.as_deref(),
        };
        if let Some(ended) = self
            .ledger
            .ended_turn_without_checkpoint(&turn.conversation_id)?
        {
            record(
                &self.ledger,
                &TurnBoundary {
                    run_id: &ended.run_id,
                    turn_id: &ended.turn_id,
                    boundary: AgentChatCheckpointBoundary::TurnEnd,
                    during_turn_id: None,
                    ..start.clone()
                },
            )?;
        }
        record(&self.ledger, &start).map(drop)
    }
}

impl gent_runtime::PromptLaunchObserver for LaunchCheckpoints {
    fn held_runs(
        &self,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Vec<AgentChatRunId>, gent_runtime::RuntimeError> {
        if occupancy::is_free() {
            return Ok(Vec::new());
        }
        let mut held = Vec::new();
        for launch in self.ledger.next_launches(provider, excluded_run_ids)? {
            let workspace = self
                .ledger
                .conversation_workspace_path(&launch.conversation_id)?;
            if workspace.is_some_and(|path| occupancy::excludes(&path)) {
                held.push(launch.run_id);
            }
        }
        Ok(held)
    }

    fn launching(&self, message_id: &str) {
        if let Err(error) = self.record_launch(message_id) {
            eprintln!("the checkpoint before {message_id} was not recorded: {error}");
        }
    }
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
