use gent_store::SqliteLedger;
use gent_types::{AgentChatCheckpointBoundary, AgentChatRunId};

use super::{Captured, TurnBoundary, capture, record};
use crate::workspace_git_gate::occupancy;

#[derive(Debug)]
pub(crate) struct LaunchSnapshots(SqliteLedger);

impl LaunchSnapshots {
    pub(crate) fn observer(
        ledger: SqliteLedger,
    ) -> std::sync::Arc<dyn gent_runtime::PromptLaunchObserver> {
        std::sync::Arc::new(Self(ledger))
    }
}

impl gent_runtime::PromptLaunchObserver for LaunchSnapshots {
    fn held_runs(&self) -> Result<Vec<AgentChatRunId>, gent_runtime::RuntimeError> {
        if occupancy::is_free() {
            return Ok(Vec::new());
        }
        Ok(self
            .0
            .pending_launch_runs()?
            .into_iter()
            .filter(|(_, execution_path)| occupancy::excludes(execution_path))
            .map(|(run_id, _)| run_id)
            .collect())
    }

    fn launching(&self, message_id: &str) {
        let turn = match self.0.launching_turn_without_checkpoint(message_id) {
            Ok(Some(turn)) => turn,
            Ok(None) => return,
            Err(error) => {
                eprintln!("the turn launching {message_id} was not read: {error}");
                return;
            }
        };
        let _admission = occupancy::admit(&turn.workspace_path);
        record_dispatch(
            &self.0,
            &TurnBoundary {
                host_epoch: turn.host_epoch,
                conversation_id: &turn.conversation_id,
                run_id: &turn.run_id,
                turn_id: &turn.turn_id,
                workspace: &turn.workspace_path,
                boundary: AgentChatCheckpointBoundary::TurnStart,
            },
            &capture(&turn.workspace_path),
        );
    }
}

pub(super) fn record_dispatch(
    ledger: &SqliteLedger,
    start: &TurnBoundary<'_>,
    captured: &Captured,
) {
    match ledger.ended_turn_without_checkpoint(start.conversation_id) {
        Ok(Some(ended)) => {
            record(
                ledger,
                &TurnBoundary {
                    run_id: &ended.run_id,
                    turn_id: &ended.turn_id,
                    boundary: AgentChatCheckpointBoundary::TurnEnd,
                    ..start.clone()
                },
                captured,
            );
        }
        Ok(None) => {}
        Err(error) => eprintln!("the turn before {} was not read: {error}", start.turn_id),
    }
    record(ledger, start, captured);
}
