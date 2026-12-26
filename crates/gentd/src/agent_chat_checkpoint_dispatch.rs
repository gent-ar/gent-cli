use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

use gent_store::{CheckpointTurn, SqliteLedger};
use gent_types::{AgentChatCheckpointBoundary, AgentChatProvider, AgentChatRunId};

use super::{Captured, TurnBoundary, commit, record, recording, stage};
use crate::workspace_git_gate::occupancy;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Snapshot {
    Running,
    Finished,
}

#[derive(Debug)]
struct Launching {
    turn: CheckpointTurn,
    prompts: Vec<String>,
}

type Snapshots = BTreeMap<(String, Option<String>), Snapshot>;

#[derive(Clone, Debug)]
pub(crate) struct LaunchSnapshots {
    ledger: SqliteLedger,
    snapshots: Arc<Mutex<Snapshots>>,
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

    fn snapshots(&self) -> MutexGuard<'_, Snapshots> {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn launching(&self, message_id: &str) -> Option<CheckpointTurn> {
        self.ledger
            .launching_turn_without_checkpoint(message_id)
            .ok()
            .flatten()
    }

    fn mark_finished(&self, launch: &Launching) {
        self.snapshots().extend(launch.prompts.iter().map(|id| {
            (
                (id.clone(), launch.turn.during_turn_id.clone()),
                Snapshot::Finished,
            )
        }));
    }

    fn start(&self, launches: Vec<Launching>) {
        let mut folders = BTreeMap::<_, Vec<_>>::new();
        for launch in launches {
            folders
                .entry(launch.turn.workspace_path.clone())
                .or_default()
                .push(launch);
        }
        for (workspace, launches) in folders {
            let taker = self.clone();
            std::thread::spawn(move || taker.take(&workspace, &launches));
        }
    }

    fn take(&self, workspace: &str, launches: &[Launching]) {
        let _admission = occupancy::admit(workspace);
        let staged = catch_unwind(|| stage(workspace))
            .unwrap_or_else(|_| Err("the snapshot stopped unexpectedly".into()));
        let captured = OnceLock::new();
        std::thread::scope(|scope| {
            for launch in launches {
                scope.spawn(|| {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        self.file(launch, || captured.get_or_init(|| commit(&staged)));
                    }));
                    self.settle(launch);
                });
            }
        });
    }

    fn settle(&self, launch: &Launching) {
        self.mark_finished(launch);
        let recorded: Vec<_> = launch
            .prompts
            .iter()
            .filter(|prompt| self.launching(prompt).is_none())
            .collect();
        self.snapshots().retain(|(id, during), _| {
            *during != launch.turn.during_turn_id || !recorded.contains(&id)
        });
    }

    fn file<'a>(&self, launch: &Launching, captured: impl FnOnce() -> &'a Captured) {
        let _recording = recording(&launch.turn.conversation_id);
        let turns: Vec<_> = launch
            .prompts
            .iter()
            .filter_map(|prompt| self.launching(prompt))
            .filter(|turn| turn.during_turn_id == launch.turn.during_turn_id)
            .filter(|turn| match self.ledger.forget_turn_start(turn) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("the earlier snapshot of {} was kept: {error}", turn.turn_id);
                    false
                }
            })
            .collect();
        self.mark_finished(launch);
        let captured = captured();
        for turn in &turns {
            record_dispatch(
                &self.ledger,
                &TurnBoundary {
                    host_epoch: turn.host_epoch,
                    conversation_id: &turn.conversation_id,
                    run_id: &turn.run_id,
                    turn_id: &turn.turn_id,
                    workspace: &turn.workspace_path,
                    boundary: AgentChatCheckpointBoundary::TurnStart,
                    during_turn_id: turn.during_turn_id.as_deref(),
                },
                captured,
            );
        }
    }

    fn hold(&self, message_id: &str) -> (bool, Option<Launching>) {
        let launching = self
            .ledger
            .launching_turn_without_checkpoint(message_id)
            .and_then(|turn| {
                turn.map(|turn| {
                    self.ledger
                        .prompts_sharing_launch_snapshot(message_id, &turn)
                        .map(|prompts| (turn, prompts))
                })
                .transpose()
            });
        let (turn, prompts) = match launching {
            Ok(Some(launching)) => launching,
            Ok(None) => {
                self.snapshots().retain(|(id, _), _| id != message_id);
                return (false, None);
            }
            Err(error) => {
                eprintln!("the turn launching {message_id} was not read: {error}");
                return (false, None);
            }
        };
        let key = |id: &str| (id.to_owned(), turn.during_turn_id.clone());
        let mut snapshots = self.snapshots();
        if let Some(snapshot) = snapshots.get(&key(message_id)) {
            return (*snapshot == Snapshot::Running, None);
        }
        snapshots.extend(prompts.iter().map(|id| (key(id), Snapshot::Running)));
        (true, Some(Launching { turn, prompts }))
    }
}

impl gent_runtime::PromptLaunchObserver for LaunchSnapshots {
    fn held_runs(
        &self,
        provider: AgentChatProvider,
        excluded_run_ids: &[AgentChatRunId],
    ) -> Result<Vec<AgentChatRunId>, gent_runtime::RuntimeError> {
        let mut held = Vec::new();
        let mut starting = Vec::new();
        for launch in self.ledger.next_launches(provider, excluded_run_ids)? {
            let restoring = !occupancy::is_free()
                && self
                    .ledger
                    .conversation_workspace_path(&launch.conversation_id)?
                    .is_some_and(|path| occupancy::excludes(&path));
            let (waits, started) = if restoring {
                (true, None)
            } else {
                self.hold(&launch.message)
            };
            starting.extend(started);
            if waits {
                held.push(launch.run_id);
            }
        }
        self.start(starting);
        Ok(held)
    }

    fn holds(&self, message_id: &str) -> bool {
        let (held, launch) = self.hold(message_id);
        self.start(launch.into_iter().collect());
        held
    }
}

fn record_dispatch(ledger: &SqliteLedger, start: &TurnBoundary<'_>, captured: &Captured) {
    match ledger.ended_turn_without_checkpoint(start.conversation_id) {
        Ok(Some(ended)) => {
            record(
                ledger,
                &TurnBoundary {
                    run_id: &ended.run_id,
                    turn_id: &ended.turn_id,
                    boundary: AgentChatCheckpointBoundary::TurnEnd,
                    during_turn_id: None,
                    ..start.clone()
                },
                captured,
            );
        }
        Ok(None) => {}
        Err(error) => eprintln!("the turn before {} was not read: {error}", start.turn_id),
    }
    if let Ok(Some(commit)) = captured
        && let Err(error) =
            ledger.record_workspace_baseline(start.conversation_id, commit, start.host_epoch)
    {
        eprintln!(
            "the workspace before {} was not kept: {error}",
            start.turn_id
        );
    }
    record(ledger, start, captured);
}
