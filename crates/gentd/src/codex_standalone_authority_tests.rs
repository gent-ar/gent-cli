use std::{
    fs,
    time::{Duration, Instant},
};

use gent_drivers::{
    process::SystemLauncher,
    supervisor::{ProcessLauncher, ProviderLaunch, SupervisorError},
};
use gent_ports::{AgentChatPromptLedger, AgentChatWorkspaceLedger};
use gent_runtime::catalog::RuntimeCapabilityProfile;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, HostEpoch, ReceiptId, WorkspaceRecord,
};

use super::{StandaloneCodexConfig, StandaloneCodexError, compose_standalone_codex};
use crate::{
    CompatibilityAssessment,
    codex_summary_runner::text_only_tests::{Codex, ended, message},
    provider_accounts::test_support::FakeProviders,
    runtime_facade::DaemonCompositionState,
};

struct RunBoundLauncher(Codex);

impl ProcessLauncher for RunBoundLauncher {
    type Process = Codex;

    fn launch(&self, launch: &ProviderLaunch) -> Result<Codex, SupervisorError> {
        launch
            .permission_binding
            .as_ref()
            .ok_or_else(|| SupervisorError::Launch("provider run authority missing".into()))?;
        self.0.launch(launch)
    }
}

#[test]
fn a_title_starts_codex_without_the_authority_of_the_finished_run() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = fs::canonicalize(directory.path()).unwrap();
    let state = DaemonCompositionState::open(
        directory.path(),
        &RuntimeCapabilityProfile::default(),
        CompatibilityAssessment::default(),
    )
    .unwrap();
    let ledger = state.ledger();
    let host_epoch = state.coordinator().status().unwrap().host_epoch;
    let conversation_id = AgentChatConversationId("chat".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch,
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6-luna".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: workspace.to_string_lossy().into_owned(),
            },
        )
        .unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("ask".into()),
            receipt_id: ReceiptId("ask".into()),
            host_epoch,
            conversation_id,
            disposition: AgentChatPromptDisposition::Send,
            text: "add a login".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    crate::readiness_test_support::release(ledger, &saved);
    let providers = FakeProviders::install(directory.path());
    let codex = Codex::default();
    codex.0.lock().unwrap().turn = vec![message("added"), ended()];
    let mut host = compose_standalone_codex(
        ledger.clone(),
        state.coordinator().clone(),
        &StandaloneCodexConfig {
            accounts: None,
            subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels::default(),
            mcp_injection: None,
            data_dir: directory.path().into(),
            coordinator_id: "gentd-standalone".into(),
            host_epoch,
            executables: providers.executables(),
            mcp_servers: None,
            mcp_config: None,
        },
        RunBoundLauncher(codex),
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    while providers.launches().is_empty() && Instant::now() < deadline {
        host.wake().unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(providers.launches().len(), 1);
}

#[test]
fn captures_an_explicit_codex_binary_without_release_material() {
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join("codex");
    fs::write(&executable, "standalone Codex executable").unwrap();
    let state = DaemonCompositionState::open(
        directory.path(),
        &RuntimeCapabilityProfile::default(),
        CompatibilityAssessment::default(),
    )
    .unwrap();

    let mut host = compose_standalone_codex(
        state.ledger().clone(),
        state.coordinator().clone(),
        &StandaloneCodexConfig {
            accounts: None,
            subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels::default(),
            mcp_injection: None,
            data_dir: tempfile::tempdir().unwrap().keep(),
            coordinator_id: "gentd-standalone".into(),
            host_epoch: HostEpoch(1),
            executables: crate::provider_executables::ProviderExecutables::explicit(
                None,
                Some(executable),
            ),
            mcp_servers: None,
            mcp_config: None,
        },
        SystemLauncher::new(64 * 1024),
    )
    .unwrap();

    assert!(host.wake().is_ok());
}

#[test]
fn rejects_missing_local_executable_before_host_composition() {
    let directory = tempfile::tempdir().unwrap();
    let state = DaemonCompositionState::open(
        directory.path(),
        &RuntimeCapabilityProfile::default(),
        CompatibilityAssessment::default(),
    )
    .unwrap();
    let result = compose_standalone_codex(
        state.ledger().clone(),
        state.coordinator().clone(),
        &StandaloneCodexConfig {
            accounts: None,
            subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels::default(),
            mcp_injection: None,
            data_dir: tempfile::tempdir().unwrap().keep(),
            coordinator_id: "gentd-standalone".into(),
            host_epoch: HostEpoch(1),
            executables: crate::provider_executables::ProviderExecutables::explicit(
                None,
                Some(directory.path().join("missing-codex")),
            ),
            mcp_servers: None,
            mcp_config: None,
        },
        SystemLauncher::new(64 * 1024),
    );
    assert!(matches!(result, Err(StandaloneCodexError::LocalLock(_))));
}
