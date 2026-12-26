use std::path::Path;

use gent_git::workspace_changes::changes_between;
use gent_store::SqliteLedger;
use gent_types::AgentChatCheckpointBoundary;

use crate::agent_chat_checkpoint_api::capture::{TurnBoundary, record_turn_end};
use crate::ordinary_lifecycle_control::OrdinaryLifecycleControl;

const TURN_PAGE: usize = 64;

pub(crate) fn record_after(ledger: &SqliteLedger, cursor: u64) -> Result<u64, String> {
    let mut cursor = cursor;
    loop {
        let (turns, next) = ledger
            .workspace_change_turns(cursor, TURN_PAGE)
            .map_err(|error| error.to_string())?;
        let full = turns.len() >= TURN_PAGE;
        for turn in turns {
            let snapshot = record_turn_end(
                ledger,
                &TurnBoundary {
                    host_epoch: turn.host_epoch,
                    conversation_id: &turn.conversation_id,
                    run_id: &turn.run_id,
                    turn_id: &turn.turn_id,
                    workspace: &turn.workspace_path,
                    boundary: AgentChatCheckpointBoundary::TurnEnd,
                    during_turn_id: None,
                },
            );
            let baseline = ledger
                .workspace_baseline(&turn.conversation_id)
                .map_err(|error| error.to_string())?;
            let (Some(baseline), Some(snapshot)) = (baseline, snapshot) else {
                continue;
            };
            let recorded = changes_between(Path::new(&turn.workspace_path), &baseline, &snapshot)
                .map_err(|error| error.to_string())
                .and_then(|changes| {
                    ledger
                        .record_workspace_changes(&turn, changes.files, changes.truncated)
                        .map_err(|error| error.to_string())
                });
            if let Err(error) = recorded {
                eprintln!(
                    "workspace changes for turn {} were not recorded: {error}",
                    turn.turn_id
                );
            }
        }
        cursor = next;
        if !full {
            return Ok(cursor);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceChangesRecorder {
    ledger: SqliteLedger,
}

impl WorkspaceChangesRecorder {
    pub(crate) fn new(ledger: SqliteLedger) -> Self {
        Self { ledger }
    }

    pub(crate) async fn run(self, control: OrdinaryLifecycleControl) {
        if control.wait_until_ready().await.is_err() {
            return;
        }
        let mut commits = self.ledger.commits();
        let Ok(mut cursor) = self.ledger.agent_chat_projection_head() else {
            eprintln!("workspace changes recorder could not read the projection head");
            return;
        };
        loop {
            tokio::select! {
                () = control.shutdown_requested() => return,
                changed = commits.changed() => if changed.is_err() { return },
            }
            let ledger = self.ledger.clone();
            match tokio::task::spawn_blocking(move || record_after(&ledger, cursor)).await {
                Ok(Ok(next)) => cursor = next,
                Ok(Err(error)) => eprintln!("workspace changes were not recorded: {error}"),
                Err(_) => eprintln!("workspace changes task failed"),
            }
        }
    }
}

#[cfg(test)]
#[path = "workspace_changes_recorder_tests.rs"]
mod tests;
