use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};

use gent_drivers::process::SystemLauncher;
use gent_ports::{AgentChatPromptLedger, AgentChatWorkspaceLedger, ConversationSummaryRunner};
use gent_runtime::{AgentChatReadService, catalog::RuntimeCapabilityProfile};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatProvider::{self, Claude, Codex},
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, HostEpoch, ReceiptId, WorkspaceRecord,
};

use super::{
    ProviderAccounts, UserHomes,
    test_support::{FakeProviders, add},
};
use crate::{
    CompatibilityAssessment,
    agent_chat_api::{PromptCommitWake, PromptWake},
    agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
    claude_standalone_authority::{StandaloneClaudeConfig, compose_standalone_claude},
    codex_standalone_authority::{StandaloneCodexConfig, compose_standalone_codex},
    ordinary_lifecycle_router::{OrdinaryProviderHost, OrdinaryPublicLifecycleRouter},
    provider_lifecycle_host::ProviderLifecycleHost,
    runtime_facade::DaemonCompositionState,
};

struct Daemon {
    accounts: ProviderAccounts,
    providers: FakeProviders,
    router: OrdinaryPublicLifecycleRouter<gent_store::SqliteLedger>,
    epoch: HostEpoch,
}

fn state(data: &Path) -> DaemonCompositionState {
    DaemonCompositionState::open(
        data,
        &RuntimeCapabilityProfile::default(),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

fn start(data: &Path) -> Daemon {
    let providers = FakeProviders::install(tempfile::tempdir_in(data).unwrap().keep().as_path());
    let state = state(data);
    state.fence_unclean_predecessor().unwrap();
    let epoch = state.coordinator().status().unwrap().host_epoch;
    let accounts = ProviderAccounts::new(
        state.ledger().clone(),
        data,
        UserHomes {
            claude: Some(data.join("user/claude")),
            codex: Some(data.join("user/codex")),
        },
    );
    let claude = compose_standalone_claude(
        state.ledger().clone(),
        state.coordinator().clone(),
        &StandaloneClaudeConfig {
            data_dir: data.into(),
            coordinator_id: "accounts".into(),
            host_epoch: epoch,
            executables: providers.executables(),
            mcp_config: None,
            mcp_injection: None,
            accounts: Some(accounts.clone()),
            subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels::default(),
        },
        SystemLauncher::new(64 * 1024),
    )
    .unwrap();
    let codex = compose_standalone_codex(
        state.ledger().clone(),
        state.coordinator().clone(),
        &StandaloneCodexConfig {
            data_dir: data.into(),
            coordinator_id: "accounts".into(),
            host_epoch: epoch,
            executables: providers.executables(),
            mcp_servers: None,
            mcp_config: None,
            mcp_injection: None,
            accounts: Some(accounts.clone()),
            subagents: crate::runtime_facade::model_catalog::subagents::SubagentModels::default(),
        },
        SystemLauncher::new(64 * 1024),
    )
    .unwrap();
    let mut router = OrdinaryPublicLifecycleRouter::new(
        AgentChatReadService::new(state.ledger().clone()),
        vec![
            Box::new(OrdinaryProviderHost::new(
                Claude,
                ProviderLifecycleHost::new(claude),
            )),
            Box::new(OrdinaryProviderHost::new(
                Codex,
                ProviderLifecycleHost::new(codex),
            )),
        ],
    )
    .unwrap();
    router.activate_recovery().unwrap();
    router.drive_once().unwrap();
    Daemon {
        accounts,
        providers,
        router,
        epoch,
    }
}

impl Daemon {
    fn conversation(&self, provider: AgentChatProvider, workspace: &Path, account: Option<&str>) {
        let key = conversation(provider, account);
        self.accounts
            .ledger
            .create_agent_chat_conversation_placed(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId(format!("create-{key}")),
                    idempotency_key: format!("create-{key}"),
                    host_epoch: self.epoch,
                    conversation_id: AgentChatConversationId(key.clone()),
                    run_id: AgentChatRunId(format!("run-{key}")),
                    selection: AgentChatSelection {
                        provider,
                        model: "haiku".into(),
                        effort: AgentChatEffort::Low,
                        mode: AgentChatMode::Ask,
                    },
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: workspace.display().to_string(),
                },
                None,
                account,
                false,
            )
            .unwrap();
    }

    fn save(
        &self,
        provider: AgentChatProvider,
        account: Option<&str>,
    ) -> Result<gent_types::AgentChatPromptSaved, gent_ports::LedgerError> {
        let key = conversation(provider, account);
        self.accounts
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("prompt-{key}")),
                receipt_id: ReceiptId(format!("prompt-{key}")),
                host_epoch: self.epoch,
                conversation_id: AgentChatConversationId(key),
                disposition: AgentChatPromptDisposition::Send,
                attachment_ids: vec![],
                tool_source_ids: vec![],
                text: "go".into(),
            })
    }

    fn prompt(&mut self, provider: AgentChatProvider, account: Option<&str>) {
        let key = conversation(provider, account);
        let saved = self.save(provider, account).unwrap();
        crate::readiness_test_support::release(&self.accounts.ledger, &saved);
        self.router
            .wake_after_prompt_commit(PromptWake {
                conversation_id: AgentChatConversationId(key),
                run_id: saved.run_id.clone(),
                receipt_id: saved.receipt.receipt_id.clone(),
                disposition: AgentChatPromptDisposition::Send,
            })
            .unwrap();
    }

    fn homes(&mut self, count: usize) -> BTreeSet<(String, String)> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.router.drive_once().unwrap();
            let launches = self.providers.launches();
            if launches.len() >= count {
                return launches
                    .into_iter()
                    .map(|launch| (launch.provider, launch.home))
                    .collect();
            }
            assert!(Instant::now() < deadline, "{launches:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn expected(
        &self,
        launches: [(AgentChatProvider, Option<&str>); 4],
    ) -> BTreeSet<(String, String)> {
        launches
            .into_iter()
            .map(|(provider, account)| {
                let home = self.accounts.home(provider, account).unwrap();
                let (name, variable) = match provider {
                    Claude => ("claude", "CLAUDE_CONFIG_DIR"),
                    _ => ("codex", "CODEX_HOME"),
                };
                let inherited = std::env::var(variable).unwrap_or_default();
                let home = home
                    .directory()
                    .map_or(inherited, |home| home.display().to_string());
                (name.to_owned(), home)
            })
            .collect()
    }
}

fn conversation(provider: AgentChatProvider, account: Option<&str>) -> String {
    format!("{provider:?}-{}", account.unwrap_or("default"))
}

#[test]
fn every_prompt_launches_with_the_home_of_its_own_run_also_after_a_restart() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(workspace.path()).unwrap();
    let first = start(data.path());
    let claude = add(&first.accounts, Claude, "Work");
    let codex = add(&first.accounts, Codex, "Work");
    let launches = [
        (Claude, None),
        (Claude, Some(claude.as_str())),
        (Codex, None),
        (Codex, Some(codex.as_str())),
    ];
    for (provider, account) in launches {
        first.conversation(provider, &workspace, account);
    }
    drop(first);
    let mut daemon = start(data.path());
    for (provider, account) in launches {
        daemon.prompt(provider, account);
    }
    assert_eq!(daemon.homes(4), daemon.expected(launches));
}

#[test]
fn a_prompt_of_a_removed_account_is_never_saved() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(workspace.path()).unwrap();
    let daemon = start(data.path());
    let account = add(&daemon.accounts, Claude, "Work");
    daemon.conversation(Claude, &workspace, Some(&account));
    daemon
        .accounts
        .ledger
        .begin_provider_account_removal(&ReceiptId("remove".into()), daemon.epoch, &account)
        .unwrap();
    assert!(matches!(
        daemon.save(Claude, Some(&account)),
        Err(gent_ports::LedgerError::Rejected(
            gent_types::AgentChatRejection::ProviderAccountRemoved
        ))
    ));
}

#[test]
fn a_prompt_fails_without_launching_when_the_rules_of_the_user_are_unusable() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(workspace.path()).unwrap();
    let mut daemon = start(data.path());
    let account = add(&daemon.accounts, Claude, "Work");
    daemon.conversation(Claude, &workspace, Some(&account));
    let settings = daemon.accounts.user.claude.clone().unwrap();
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("settings.json"), "{").unwrap();
    daemon.prompt(Claude, Some(&account));
    let reads = AgentChatReadService::new(daemon.accounts.ledger.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        daemon.router.drive_once().unwrap();
        let page = reads
            .transcript(&conversation(Claude, Some(&account)), None, 20)
            .unwrap();
        if page
            .events
            .iter()
            .any(|event| event.event_id.starts_with("prelaunch-failed:"))
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{page:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(daemon.providers.launches(), []);
}

#[test]
fn summaries_and_side_questions_use_the_account_of_the_conversation() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let mut daemon = start(data.path());
    let claude = add(&daemon.accounts, Claude, "Work");
    let codex = add(&daemon.accounts, Codex, "Work");
    let sources = AgentChatSideQuestionRunnerSources {
        data_dir: data.path().into(),
        executables: daemon.providers.executables(),
        claurst_models: None,
        accounts: Some(daemon.accounts.clone()),
    };
    let ask = |provider, account: Option<&str>| {
        let name = if provider == Claude {
            "claude"
        } else {
            "codex"
        };
        let runner: Box<dyn ConversationSummaryRunner> = sources
            .resolve(provider, workspace.path().to_str(), "conversation")
            .unwrap();
        runner.run_summary(name, account, "haiku", "why?")
    };
    let launches = [
        (Claude, None),
        (Claude, Some(claude.as_str())),
        (Codex, None),
        (Codex, Some(codex.as_str())),
    ];
    for (provider, account) in launches {
        assert!(ask(provider, account).is_err());
    }
    assert_eq!(daemon.homes(4), daemon.expected(launches));
    daemon
        .accounts
        .ledger
        .begin_provider_account_removal(&ReceiptId("remove".into()), daemon.epoch, &claude)
        .unwrap();
    assert!(ask(Claude, Some(&claude)).is_err());
    assert_eq!(daemon.providers.launches().len(), 4);
}
