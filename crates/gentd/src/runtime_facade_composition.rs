//! Typed capability-profile composition for the single daemon ledger and coordinator.

use std::path::{Path, PathBuf};

use gent_ports::{IngressMode, Ledger};
use gent_runtime::Coordinator;
use gent_runtime::catalog::{RuntimeCapabilityProfile, declared_capabilities_with_profiles};
use gent_store::SqliteLedger;

use super::RuntimeFacade;
use crate::compatibility_assessment::CompatibilityAssessment;
use crate::runtime_update_config::DaemonRuntimeUpdateChecks;

/// The one already-open durable state shared by future daemon compositions.
///
/// Opening this state prepares only current local storage and its profile-derived capabilities.
/// It does not discover or launch a provider, and does not select any authority profile.
#[derive(Debug)]
pub(crate) struct DaemonCompositionState {
    pub(super) data_dir: PathBuf,
    pub(super) ledger: SqliteLedger,
    pub(super) coordinator: Coordinator<SqliteLedger>,
    pub(super) capability_profile: RuntimeCapabilityProfile,
    pub(super) compatibility: CompatibilityAssessment,
}

impl DaemonCompositionState {
    /// Opens the single Gent ledger and coordinator from one typed authority profile.
    ///
    /// # Errors
    /// Returns an error when the local durable state cannot open.
    pub(crate) fn open(
        data_dir: &Path,
        capability_profile: &RuntimeCapabilityProfile,
        compatibility: CompatibilityAssessment,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let capabilities = declared_capabilities_with_profiles(capability_profile);
        let ledger = SqliteLedger::open(data_dir.join("gent.db"))?;
        ledger.purge_stream_fragments_in_background();
        let coordinator = Coordinator::new(ledger.clone(), capabilities);
        Ok(Self {
            data_dir: data_dir.into(),
            ledger,
            coordinator,
            capability_profile: capability_profile.clone(),
            compatibility,
        })
    }

    pub(crate) fn fence_unclean_predecessor(&self) -> Result<(), Box<dyn std::error::Error>> {
        let epoch = self.coordinator.status()?.host_epoch;
        self.coordinator.close_ingress(epoch)?;
        self.coordinator.fence_and_open(epoch)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    #[must_use]
    pub(crate) fn ledger(&self) -> &SqliteLedger {
        &self.ledger
    }

    #[must_use]
    pub(crate) fn coordinator(&self) -> &Coordinator<SqliteLedger> {
        &self.coordinator
    }

    #[must_use]
    pub(crate) fn capability_profile(&self) -> &RuntimeCapabilityProfile {
        &self.capability_profile
    }

    #[must_use]
    pub(crate) fn compatibility(&self) -> &CompatibilityAssessment {
        &self.compatibility
    }
}

pub(crate) fn fence_open_predecessor(data_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let ledger = SqliteLedger::open(data_dir.join("gent.db"))?;
    let ingress = ledger.host_ingress()?;
    if ingress.mode == IngressMode::Open {
        ledger.close_ingress(ingress.epoch)?;
        ledger.fence_and_open(ingress.epoch)?;
    }
    Ok(())
}

/// Builds the current observer-only daemon composition.
///
/// # Errors
/// Returns an error when required local storage cannot open.
pub(super) fn require_declared_authorities(
    capability_profile: &RuntimeCapabilityProfile,
    [
        provider_readiness,
        prompt_provider_provision,
        provider_auth,
        local_models,
        agent_chat_permissions,
    ]: [bool; 5],
) -> Result<(), &'static str> {
    if capability_profile.provider_readiness_enabled() && !provider_readiness {
        return Err("provider readiness requires an explicit private authority composition");
    }
    if !capability_profile.provider_readiness_enabled() && provider_readiness {
        return Err("provider readiness authority requires its typed capability profile");
    }
    if capability_profile.prompt_provider_provision_enabled() != prompt_provider_provision {
        return Err("prompt provider provision requires an explicit typed authority composition");
    }
    if capability_profile.provider_auth_enabled() != provider_auth {
        return Err("provider authentication requires an explicit standalone authority");
    }
    if capability_profile.local_models_enabled() != local_models {
        return Err("local models require an explicit curated catalogue composition");
    }
    if capability_profile.agent_chat_permissions_enabled() != agent_chat_permissions {
        return Err("agent-chat permissions require an explicit async receipt authority");
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn build_runtime(
    data_dir: &Path,
    capability_profile: &RuntimeCapabilityProfile,
    compatibility: CompatibilityAssessment,
) -> Result<RuntimeFacade, Box<dyn std::error::Error>> {
    build_runtime_with_update_checks(data_dir, capability_profile, compatibility, None)
}

/// Builds the daemon with explicit update checks and durable-chat read profiles.
///
/// # Errors
/// Returns an error when required local storage cannot open.
pub(crate) fn build_runtime_with_update_checks(
    data_dir: &Path,
    capability_profile: &RuntimeCapabilityProfile,
    compatibility: CompatibilityAssessment,
    runtime_update_checks: Option<DaemonRuntimeUpdateChecks>,
) -> Result<RuntimeFacade, Box<dyn std::error::Error>> {
    let state = DaemonCompositionState::open(data_dir, capability_profile, compatibility)?;
    RuntimeFacade::from_state(state, runtime_update_checks)
}
