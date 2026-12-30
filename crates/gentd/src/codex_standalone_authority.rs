use std::{path::PathBuf, sync::Arc};

use gent_drivers::{
    buffering::BufferPolicy, codex_prompt_runner::CodexPromptRunner, supervisor::ProcessLauncher,
};
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_types::HostEpoch;

use crate::{
    approved_codex_host::ApprovedCodexHost,
    authority_profile::{
        AuthorityProfileConfig, AuthorityProfileError, PublicDriverApproval, PublicDriverRequest,
        ValidatedAuthorityProfile,
    },
    codex_authority_supervisor::{
        PrivateCodexEscalation, PrivateCodexShutdown, PrivateCodexSupervisor, PrivateCodexWake,
    },
    codex_summary_runner::CodexSummaryRunner,
    local_provider_locks::{LocalProviderLockError, LocalProviderLocks},
    private_lifecycle_loop::PrivateLifecycleOwner,
    public_driver_runtime::{PublicDriversRuntime, PublicDriversRuntimeError},
};

const BUFFERED_FRAMES: usize = 16;
const BUFFERED_BYTES: usize = gent_drivers::MAX_PROVIDER_FRAME_BYTES;
const STREAM_CAPTURE_BYTES: usize = 64 * 1024;
const MAX_ACTIVE_CODEX_RUNS: usize = 4;
const STANDALONE_EVIDENCE_REFERENCE: &str = "standalone-local-codex-v1";

#[derive(Clone, Debug)]
pub(crate) struct StandaloneCodexConfig {
    pub(crate) data_dir: PathBuf,
    pub(crate) coordinator_id: String,
    pub(crate) host_epoch: HostEpoch,
    pub(crate) executables: crate::provider_executables::ProviderExecutables,
    pub(crate) mcp_servers: Option<serde_json::Value>,
    pub(crate) mcp_config: Option<PathBuf>,
    pub(crate) mcp_injection: Option<crate::standalone_mcp_config::InjectedInternalMcp>,
    pub(crate) accounts: Option<crate::provider_accounts::ProviderAccounts>,
    pub(crate) subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels,
}

type StandaloneCodexRunner<L> = CodexPromptRunner<L, <L as ProcessLauncher>::Process>;

pub(crate) struct StandaloneCodexHost<L: ProcessLauncher> {
    supervisor: PrivateCodexSupervisor<SqliteLedger, StandaloneCodexRunner<L>, LocalProviderLocks>,
}

impl<L> StandaloneCodexHost<L>
where
    L: ProcessLauncher + 'static,
{
    pub(crate) fn wake(&mut self) -> Result<PrivateCodexWake, gent_runtime::RuntimeError> {
        self.supervisor.wake()
    }

    pub(crate) fn request_shutdown(
        &mut self,
    ) -> Result<PrivateCodexShutdown, gent_runtime::RuntimeError> {
        self.supervisor.request_shutdown()
    }

    pub(crate) fn respond_permission(
        &self,
        run_id: &str,
        request_id: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        answers: Option<serde_json::Value>,
    ) -> Result<(), gent_runtime::RuntimeError> {
        self.supervisor
            .respond_permission(run_id, request_id, decision, answers)
    }

    pub(crate) fn escalate_shutdown(
        &mut self,
    ) -> Result<PrivateCodexEscalation, gent_runtime::RuntimeError> {
        self.supervisor.escalate_shutdown()
    }
}

impl<L> PrivateLifecycleOwner for StandaloneCodexHost<L>
where
    L: ProcessLauncher + 'static,
{
    type Wake = PrivateCodexWake;
    type Shutdown = PrivateCodexShutdown;
    type Escalation = PrivateCodexEscalation;
    type Error = gent_runtime::RuntimeError;

    fn wake(&mut self) -> Result<Self::Wake, Self::Error> {
        self.supervisor.wake()
    }

    fn request_shutdown(&mut self) -> Result<Self::Shutdown, Self::Error> {
        self.supervisor.request_shutdown()
    }

    fn escalate_shutdown(&mut self) -> Result<Self::Escalation, Self::Error> {
        self.supervisor.escalate_shutdown()
    }

    fn needs_drive(&self) -> bool {
        self.supervisor.needs_drive()
    }

    fn shutdown_complete(&self) -> bool {
        self.supervisor.shutdown_complete()
    }

    fn respond_codex_permission(
        &self,
        run_id: &str,
        request_id: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        answers: Option<serde_json::Value>,
    ) -> Result<(), crate::ordinary_lifecycle_host::Undelivered> {
        self.respond_permission(run_id, request_id, decision, answers)
            .map_err(|error| crate::ordinary_lifecycle_host::Undelivered::of(&error))
    }

    fn interrupt_run(&mut self, run_id: &str) -> Result<(), ()> {
        self.supervisor.interrupt_run(run_id).map_err(|_| ())
    }
    fn tend_warm_pool(
        &mut self,
        request: &crate::provider_warm_pool::WarmPoolRequest,
    ) -> Result<Option<gent_protocol::ProviderWarmOutcome>, ()> {
        self.supervisor
            .tend_warm_pool(request)
            .map_err(|error| eprintln!("provider warm pool failed: {error}"))
    }
    fn interrupt_turn(&mut self, run_id: &str, turn_id: &str) -> Result<(), ()> {
        self.supervisor
            .interrupt_turn(run_id, turn_id)
            .map_err(|_| ())
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StandaloneCodexError {
    #[error("standalone Codex coordinator identity must be bounded and nonempty")]
    InvalidCoordinator,
    #[error(transparent)]
    LocalLock(#[from] LocalProviderLockError),
    #[error(transparent)]
    Profile(#[from] AuthorityProfileError),
    #[error(transparent)]
    Runtime(#[from] PublicDriversRuntimeError),
}

pub(crate) fn compose_standalone_codex<L>(
    ledger: SqliteLedger,
    coordinator: Coordinator<SqliteLedger>,
    config: &StandaloneCodexConfig,
    launcher: L,
) -> Result<StandaloneCodexHost<L>, StandaloneCodexError>
where
    L: ProcessLauncher + 'static,
{
    validate(config)?;
    let resolver = config
        .executables
        .locks(gent_types::AgentChatProvider::Codex)?;
    let summaries =
        crate::conversation_summary_log::in_background("codex", ledger.clone(), |subject| {
            CodexSummaryRunner::new(
                crate::node_runtime_lock::standalone_provider_launcher(STREAM_CAPTURE_BYTES),
                Arc::new(resolver.clone()),
                std::env::temp_dir(),
                config.accounts.clone(),
            )
            .about(subject)
        });

    let runner = CodexPromptRunner::new(
        launcher,
        BufferPolicy::new(BUFFERED_FRAMES, BUFFERED_BYTES, 0, 0)
            .expect("fixed standalone Codex buffer policy is valid"),
        config.mcp_servers.clone(),
        config.mcp_config.clone(),
    );
    let checkpoints =
        crate::agent_chat_checkpoint_api::capture::LaunchCheckpoints::observer(ledger.clone());
    let runtime = PublicDriversRuntime::new_standalone_local(
        profile()?,
        coordinator,
        ledger,
        runner,
        resolver,
    )?
    .with_internal_mcp(config.mcp_injection.clone())
    .with_accounts(config.accounts.clone())
    .with_subagents(config.subagents.clone())
    .with_launch_observer(checkpoints)
    .with_attachment_roots(
        config.data_dir.join("attachments"),
        config.data_dir.join("provider-attachments").join("codex"),
    );
    Ok(StandaloneCodexHost {
        supervisor: PrivateCodexSupervisor::new(
            ApprovedCodexHost::new(
                runtime,
                config.coordinator_id.clone(),
                config.host_epoch,
                MAX_ACTIVE_CODEX_RUNS,
            )
            .with_summaries(summaries),
        ),
    })
}

fn validate(config: &StandaloneCodexConfig) -> Result<(), StandaloneCodexError> {
    (!config.coordinator_id.trim().is_empty() && config.coordinator_id.len() <= 256)
        .then_some(())
        .ok_or(StandaloneCodexError::InvalidCoordinator)
}

fn profile() -> Result<ValidatedAuthorityProfile, StandaloneCodexError> {
    AuthorityProfileConfig {
        public_drivers: PublicDriverRequest::Approved(PublicDriverApproval {
            evidence_reference: STANDALONE_EVIDENCE_REFERENCE.into(),
            compatibility_manifest_sha256: "0".repeat(64),
        }),
        ..AuthorityProfileConfig::default()
    }
    .validate()
    .map_err(StandaloneCodexError::from)
}

#[cfg(all(test, unix))]
#[path = "codex_fake_cli_harness.rs"]
mod fake_cli;
#[cfg(all(test, unix))]
#[path = "codex_goal_pursuit_tests.rs"]
mod goal_pursuit_tests;
#[cfg(all(test, unix))]
#[path = "codex_session_continuity_tests.rs"]
mod session_continuity_tests;
#[cfg(all(test, unix))]
#[path = "codex_steer_tests.rs"]
mod steer_tests;
#[cfg(test)]
#[path = "codex_standalone_authority_tests.rs"]
mod tests;
