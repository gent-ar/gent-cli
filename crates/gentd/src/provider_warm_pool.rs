use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use gent_protocol::ProviderWarmOutcome;

use crate::provider_run_state::RunLiveness;

const UNPROMPTED_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const SERVED_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const FAILED_WARM_BACKOFF: Duration = Duration::from_secs(60);

#[cfg(any(windows, test))]
fn low_memory_headroom(available_physical: u64, available_commit: Option<u64>) -> bool {
    // Keep room for work the user actually requests. A cold provider can need
    // both resident memory and additional commit before the first response.
    const PHYSICAL_RESERVE: u64 = 512 * 1024 * 1024;
    const COMMIT_RESERVE: u64 = 1024 * 1024 * 1024;
    available_physical < PHYSICAL_RESERVE
        || available_commit.is_some_and(|available| available < COMMIT_RESERVE)
}

#[cfg(windows)]
pub(crate) fn under_memory_pressure() -> bool {
    let refresh =
        sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything());
    let memory = sysinfo::System::new_with_specifics(refresh);
    // On Windows sysinfo subtracts physical RAM from both system commit counters.
    // Their difference is exact once committed memory exceeds physical RAM.
    let committed_above_ram = memory.used_swap();
    let available_commit =
        (committed_above_ram > 0).then(|| memory.total_swap().saturating_sub(committed_above_ram));
    memory.total_memory() > 0 && low_memory_headroom(memory.available_memory(), available_commit)
}

#[cfg(not(windows))]
pub(crate) fn under_memory_pressure() -> bool {
    false
}

#[derive(Debug, Default)]
pub(crate) struct WarmFailures(BTreeMap<String, Instant>);

impl WarmFailures {
    pub(crate) fn record(&mut self, run_id: &str, now: Instant) {
        self.0.insert(run_id.to_owned(), now);
    }

    pub(crate) fn backing_off(&mut self, run_id: &str, now: Instant) -> bool {
        self.0
            .retain(|_, failed| now.saturating_duration_since(*failed) < FAILED_WARM_BACKOFF);
        self.0.contains_key(run_id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WarmTarget {
    pub(crate) conversation_id: String,
    pub(crate) run_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WarmPoolRequest {
    pub(crate) now: Instant,
    pub(crate) target: Option<WarmTarget>,
}

impl WarmPoolRequest {
    pub(crate) fn unavailable(&self) -> Option<ProviderWarmOutcome> {
        self.refused(ProviderWarmOutcome::Unavailable)
    }

    pub(crate) fn refused(&self, outcome: ProviderWarmOutcome) -> Option<ProviderWarmOutcome> {
        self.target.as_ref().map(|_| outcome)
    }
}

pub(crate) struct WarmRun<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) conversation_id: &'a str,
    pub(crate) idle: bool,
    pub(crate) last_dispatch: u64,
}

pub(crate) struct IdleRun<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) idle_for: Duration,
    pub(crate) served: bool,
    pub(crate) current: bool,
}

pub(crate) struct IdleCandidate {
    run_id: String,
    conversation_id: String,
    since: Instant,
    served: bool,
}

impl IdleCandidate {
    pub(crate) fn served(
        run_id: &str,
        conversation_id: &str,
        idle_since: &mut Option<Instant>,
        liveness: RunLiveness,
        now: Instant,
    ) -> Option<Self> {
        if !liveness.idle() {
            *idle_since = None;
            return None;
        }
        Some(Self {
            run_id: run_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            since: *idle_since.get_or_insert(now),
            served: true,
        })
    }

    pub(crate) fn unprompted(run_id: &str, conversation_id: &str, since: Instant) -> Self {
        Self {
            run_id: run_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            since,
            served: false,
        }
    }
}

pub(crate) fn reaped<E>(
    now: Instant,
    candidates: &[IdleCandidate],
    is_current: impl Fn(&str, &str) -> Result<bool, E>,
) -> Vec<String> {
    if under_memory_pressure() {
        return candidates
            .iter()
            .map(|candidate| candidate.run_id.clone())
            .collect();
    }
    expired(
        candidates.iter().map(|candidate| IdleRun {
            run_id: &candidate.run_id,
            idle_for: now.saturating_duration_since(candidate.since),
            served: candidate.served,
            current: !matches!(
                is_current(&candidate.conversation_id, &candidate.run_id),
                Ok(false)
            ),
        }),
        false,
    )
}

struct Room {
    evicted: Vec<String>,
    fits: bool,
}

pub(crate) fn evictions<'a>(
    runs: impl IntoIterator<Item = WarmRun<'a>>,
    run_id: &str,
    conversation_id: &str,
    capacity: usize,
) -> Vec<String> {
    room(runs, run_id, conversation_id, capacity).evicted
}

pub(crate) fn admission<'a>(
    runs: impl IntoIterator<Item = WarmRun<'a>>,
    run_id: &str,
    conversation_id: &str,
    capacity: usize,
) -> Result<Vec<String>, ProviderWarmOutcome> {
    let runs = runs.into_iter().collect::<Vec<_>>();
    if let Some(run) = runs.iter().find(|run| run.run_id == run_id) {
        return Err(if run.idle {
            ProviderWarmOutcome::AlreadyWarm
        } else {
            ProviderWarmOutcome::TurnActive
        });
    }
    if runs
        .iter()
        .any(|run| run.conversation_id == conversation_id && !run.idle)
    {
        return Err(ProviderWarmOutcome::TurnActive);
    }
    let room = room(runs, run_id, conversation_id, capacity);
    room.fits
        .then_some(room.evicted)
        .ok_or(ProviderWarmOutcome::PoolFull)
}

pub(crate) fn expired<'a>(
    runs: impl IntoIterator<Item = IdleRun<'a>>,
    under_pressure: bool,
) -> Vec<String> {
    runs.into_iter()
        .filter(|run| {
            let timeout = if run.served {
                SERVED_IDLE_TIMEOUT
            } else {
                UNPROMPTED_IDLE_TIMEOUT
            };
            under_pressure || !run.current || run.idle_for >= timeout
        })
        .map(|run| run.run_id.to_owned())
        .collect()
}

pub(crate) fn discarded<'a, E>(
    runs: impl IntoIterator<Item = WarmRun<'a>>,
    is_discarded: impl Fn(&str) -> Result<bool, E>,
) -> Result<Vec<String>, E> {
    let mut discarded = Vec::new();
    for run in runs {
        if is_discarded(run.conversation_id)? {
            discarded.push(run.run_id.to_owned());
        }
    }
    Ok(discarded)
}

pub(crate) fn release_each<E>(
    run_ids: Vec<String>,
    mut release: impl FnMut(&str) -> Result<(), E>,
) -> Result<(), E> {
    let mut failure = None;
    for run_id in run_ids {
        if let Err(error) = release(&run_id) {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn room<'a>(
    runs: impl IntoIterator<Item = WarmRun<'a>>,
    run_id: &str,
    conversation_id: &str,
    capacity: usize,
) -> Room {
    let runs = runs.into_iter().collect::<Vec<_>>();
    let (superseded, kept): (Vec<_>, Vec<_>) = runs.into_iter().partition(|run| {
        run.idle && run.conversation_id == conversation_id && run.run_id != run_id
    });
    let mut idle = kept.iter().filter(|run| run.idle).collect::<Vec<_>>();
    idle.sort_by_key(|run| run.last_dispatch);
    let overflow = kept.len().saturating_add(1).saturating_sub(capacity.max(1));
    let reclaimed = overflow.min(idle.len());
    Room {
        evicted: superseded
            .iter()
            .chain(idle.into_iter().take(overflow))
            .map(|run| run.run_id.to_owned())
            .collect(),
        fits: reclaimed == overflow,
    }
}

#[cfg(test)]
#[path = "provider_warm_pool_tests.rs"]
mod tests;
