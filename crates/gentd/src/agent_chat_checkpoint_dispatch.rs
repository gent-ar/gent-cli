use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use gent_store::SqliteLedger;
use gent_types::{AgentChatCheckpointBoundary, AgentChatProvider, AgentChatRunId};

use super::{Captured, TurnBoundary, capture, record};
use crate::workspace_git_gate::occupancy;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Snapshot {
    Running,
    Finished,
}

#[derive(Clone, Debug)]
pub(crate) struct LaunchSnapshots {
    ledger: SqliteLedger,
    snapshots: Arc<Mutex<BTreeMap<String, Snapshot>>>,
}

impl LaunchSnapshots {
    pub(crate) fn observer(
        ledger: SqliteLedger,
    ) -> std::sync::Arc<dyn gent_runtime::PromptLaunchObserver> {
        Arc::new(Self {
            ledger,
            snapshots: Arc::default(),
        })
    }

    fn snapshots(&self) -> MutexGuard<'_, BTreeMap<String, Snapshot>> {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, message_id: &str) {
        let waiting = || {
            self.ledger
                .launching_turn_without_checkpoint(message_id)
                .ok()
                .flatten()
        };
        let Some(turn) = waiting() else { return };
        let _admission = occupancy::admit(&turn.workspace_path);
        let captured = capture(&turn.workspace_path);
        if waiting().is_none() {
            return;
        }
        record_dispatch(
            &self.ledger,
            &TurnBoundary {
                host_epoch: turn.host_epoch,
                conversation_id: &turn.conversation_id,
                run_id: &turn.run_id,
                turn_id: &turn.turn_id,
                workspace: &turn.workspace_path,
                boundary: AgentChatCheckpointBoundary::TurnStart,
            },
            &captured,
        );
    }
}

impl gent_runtime::PromptLaunchObserver for LaunchSnapshots {
    fn held_runs(
        &self,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Vec<AgentChatRunId>, gent_runtime::RuntimeError> {
        let mut held = Vec::new();
        for launch in self.ledger.next_launches(provider, excluded_run_ids)? {
            let restoring = !occupancy::is_free()
                && self
                    .ledger
                    .conversation_workspace_path(&launch.conversation_id)?
                    .is_some_and(|path| occupancy::excludes(&path));
            if restoring || self.holds(&launch.message) {
                held.push(launch.run_id);
            }
        }
        Ok(held)
    }

    fn holds(&self, message_id: &str) -> bool {
        match self.ledger.launching_turn_without_checkpoint(message_id) {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.snapshots().remove(message_id);
                return false;
            }
            Err(error) => {
                eprintln!("the turn launching {message_id} was not read: {error}");
                return false;
            }
        }
        let mut snapshots = self.snapshots();
        if let Some(snapshot) = snapshots.get(message_id) {
            return *snapshot == Snapshot::Running;
        }
        snapshots.insert(message_id.to_owned(), Snapshot::Running);
        let (taker, message_id) = (self.clone(), message_id.to_owned());
        std::thread::spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                taker.take(&message_id);
            }));
            taker.snapshots().insert(message_id, Snapshot::Finished);
        });
        true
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
