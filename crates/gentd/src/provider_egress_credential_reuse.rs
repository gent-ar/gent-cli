use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gent_drivers::ProviderHome;
use gent_types::RunVersionLock;

use super::EgressError;

const REUSE_WINDOW: Duration = Duration::from_secs(300);

pub(super) static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn forget_credentials() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

#[cfg(test)]
pub(crate) fn credential_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

#[derive(Eq, Hash, PartialEq)]
pub(super) struct CredentialKey {
    executable: String,
    digest_sha256: String,
    workspace: PathBuf,
    home: Option<PathBuf>,
}

impl CredentialKey {
    pub(super) fn new(lock: &RunVersionLock, workspace: &Path, home: &ProviderHome) -> Self {
        Self {
            executable: lock.canonical_path.clone(),
            digest_sha256: lock.digest_sha256.clone(),
            workspace: workspace.to_path_buf(),
            home: home.directory().map(Path::to_path_buf),
        }
    }
}

struct Resolved<V> {
    until: Instant,
    generation: u64,
    value: V,
}

pub(super) struct CredentialReuse<V> {
    entries: OnceLock<Mutex<HashMap<CredentialKey, Resolved<V>>>>,
    current: &'static AtomicU64,
}

impl<V: Clone> CredentialReuse<V> {
    pub(super) const fn new(current: &'static AtomicU64) -> Self {
        Self {
            entries: OnceLock::new(),
            current,
        }
    }

    pub(super) fn resolve(
        &self,
        key: CredentialKey,
        valid_for: impl FnOnce(&V) -> Duration,
        resolve: impl FnOnce() -> Result<V, EgressError>,
    ) -> Result<V, EgressError> {
        let entries = self.entries.get_or_init(Mutex::default);
        let started = Instant::now();
        let generation = self.current.load(Ordering::Acquire);
        if let Some(resolved) = entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            && resolved.until > started
            && resolved.generation == generation
        {
            return Ok(resolved.value.clone());
        }
        let credential = resolve()?;
        let until = started + valid_for(&credential).min(REUSE_WINDOW);
        entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                key,
                Resolved {
                    until,
                    generation,
                    value: credential.clone(),
                },
            );
        Ok(credential)
    }
}

#[cfg(test)]
#[path = "provider_egress_credential_reuse_tests.rs"]
mod tests;
