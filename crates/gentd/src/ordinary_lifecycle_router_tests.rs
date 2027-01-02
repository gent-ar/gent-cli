use std::sync::{Arc, Mutex};

use gent_ports::{AgentChatReadLedger, LedgerError};
use gent_runtime::AgentChatReadService;
use gent_types::{
    AgentChatConversationDetail, AgentChatConversationId, AgentChatConversationSummary,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRun, AgentChatRunId,
    AgentChatRunState, AgentChatSelection, NormalizedTranscriptPage, ReceiptId,
};

use crate::agent_chat_api::{PromptCommitWake, PromptWake};
use crate::ordinary_lifecycle_router::{
    OrdinaryLifecycleHost, OrdinaryLifecycleRouterError, OrdinaryProviderHost,
    OrdinaryPublicLifecycleRouter,
};
use crate::private_lifecycle_loop::PrivateLifecycleOwner;
use crate::provider_lifecycle_host::ProviderLifecycleHost;

#[derive(Clone)]
struct Ledger {
    provider: AgentChatProvider,
}

impl AgentChatReadLedger for Ledger {
    fn read_agent_chat_summary(
        &self,
        _: &str,
    ) -> Result<AgentChatConversationSummary, LedgerError> {
        Ok(summary(self.provider))
    }

    fn read_agent_chat_detail(&self, _: &str) -> Result<AgentChatConversationDetail, LedgerError> {
        Ok(AgentChatConversationDetail {
            summary: summary(self.provider),
            current_run_id: "run".into(),
            runs: vec![AgentChatRun {
                account_id: None,
                run_id: "run-1".into(),
                parent_run_id: None,
                selection: selection(self.provider),
                state: AgentChatRunState::Idle,
            }],
        })
    }

    fn read_agent_chat_transcript(
        &self,
        _: &str,
        _: Option<u64>,
        _: u16,
    ) -> Result<NormalizedTranscriptPage, LedgerError> {
        unreachable!()
    }
}

#[derive(Clone)]
struct Host {
    provider: AgentChatProvider,
    calls: Arc<Mutex<Vec<&'static str>>>,
    armed: bool,
}

impl OrdinaryLifecycleHost for Host {
    fn provider(&self) -> AgentChatProvider {
        self.provider
    }

    fn arm_authority_recovery(&mut self) -> Result<(), ()> {
        self.armed = true;
        self.calls.lock().unwrap().push("recovery");
        Ok(())
    }

    fn wake(&mut self) -> Result<(), ()> {
        self.armed = true;
        self.calls.lock().unwrap().push("wake");
        Ok(())
    }

    fn drive(&mut self) -> Result<(), crate::ordinary_lifecycle_host::DriveFailure> {
        self.armed = false;
        self.calls.lock().unwrap().push("drive");
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        self.armed
    }

    fn respond_claude_permission(
        &self,
        _: &str,
        _: &str,
        _: gent_drivers::claude_control::ClaudePermissionBehavior,
        _: bool,
    ) -> Result<(), crate::ordinary_lifecycle_host::Undelivered> {
        self.calls.lock().unwrap().push("permission");
        Ok(())
    }

    fn interrupt_run(&mut self, _: &str) -> Result<(), ()> {
        self.calls.lock().unwrap().push("interrupt");
        Ok(())
    }
}

#[test]
fn committed_prompt_routes_only_from_its_durable_run_selection() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Codex,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );

    router.wake_after_prompt_commit(wake()).unwrap();
    assert!(claude_calls.lock().unwrap().is_empty());
    assert_eq!(&*codex_calls.lock().unwrap(), &["wake"]);
}

#[test]
fn claude_permission_response_reaches_only_the_claude_owner() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let router = router(
        AgentChatProvider::Codex,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );

    router
        .respond_claude_permission(
            "run-1",
            "request-1",
            gent_drivers::claude_control::ClaudePermissionBehavior::Allow,
            false,
        )
        .unwrap();

    assert_eq!(&*claude_calls.lock().unwrap(), &["permission"]);
    assert!(codex_calls.lock().unwrap().is_empty());
}

#[test]
fn interrupt_reaches_only_the_selected_provider_owner() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );

    router
        .interrupt_run(AgentChatProvider::Claude, "run-1")
        .unwrap();

    assert_eq!(&*claude_calls.lock().unwrap(), &["interrupt"]);
    assert!(codex_calls.lock().unwrap().is_empty());
}

#[test]
fn unavailable_private_bridge_host_fails_closed_without_waking_another_provider() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = OrdinaryPublicLifecycleRouter::new(
        AgentChatReadService::new(Ledger {
            provider: AgentChatProvider::Claurst,
        }),
        vec![host(AgentChatProvider::Claude, Arc::clone(&claude_calls))],
    )
    .unwrap();

    assert_eq!(
        router.wake_after_prompt_commit(wake()),
        Err(OrdinaryLifecycleRouterError::HostUnavailable(
            AgentChatProvider::Claurst
        ))
    );
    assert!(claude_calls.lock().unwrap().is_empty());
}

#[test]
fn cadence_skips_unarmed_hosts_and_drives_each_armed_host_once() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );

    assert!(!router.drive_once().unwrap());
    assert!(claude_calls.lock().unwrap().is_empty());
    assert!(codex_calls.lock().unwrap().is_empty());

    router.wake_after_prompt_commit(wake()).unwrap();
    assert!(!router.drive_once().unwrap());
    assert_eq!(&*claude_calls.lock().unwrap(), &["wake", "drive"]);
    assert!(codex_calls.lock().unwrap().is_empty());
}

#[test]
fn authority_recovery_arms_all_hosts_without_starting_them_inline() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );

    router.activate_recovery().unwrap();
    assert_eq!(&*claude_calls.lock().unwrap(), &["recovery"]);
    assert_eq!(&*codex_calls.lock().unwrap(), &["recovery"]);
    assert!(!router.drive_once().unwrap());
    assert_eq!(&*claude_calls.lock().unwrap(), &["recovery", "drive"]);
    assert_eq!(&*codex_calls.lock().unwrap(), &["recovery", "drive"]);
}

#[test]
fn concrete_lifecycle_adapter_only_drives_after_commit_wake() {
    let owner = Owner::default();
    let calls = Arc::clone(&owner.calls);
    let mut host =
        OrdinaryProviderHost::new(AgentChatProvider::Codex, ProviderLifecycleHost::new(owner));

    assert_eq!(host.provider(), AgentChatProvider::Codex);
    host.wake().unwrap();
    assert!(calls.lock().unwrap().is_empty());
    host.drive().unwrap();
    assert_eq!(&*calls.lock().unwrap(), &["wake"]);
}

#[derive(Debug, Default)]
struct Owner {
    calls: Arc<Mutex<Vec<&'static str>>>,
}

impl PrivateLifecycleOwner for Owner {
    type Wake = ();
    type Shutdown = ();
    type Escalation = ();
    type Error = gent_runtime::RuntimeError;

    fn wake(&mut self) -> Result<Self::Wake, Self::Error> {
        self.calls.lock().unwrap().push("wake");
        Ok(())
    }

    fn request_shutdown(&mut self) -> Result<Self::Shutdown, Self::Error> {
        Ok(())
    }

    fn escalate_shutdown(&mut self) -> Result<Self::Escalation, Self::Error> {
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        false
    }
}

fn router(
    provider: AgentChatProvider,
    claude: Box<dyn OrdinaryLifecycleHost>,
    codex: Box<dyn OrdinaryLifecycleHost>,
) -> OrdinaryPublicLifecycleRouter<Ledger> {
    OrdinaryPublicLifecycleRouter::new(
        AgentChatReadService::new(Ledger { provider }),
        vec![claude, codex],
    )
    .unwrap()
}

fn host(
    provider: AgentChatProvider,
    calls: Arc<Mutex<Vec<&'static str>>>,
) -> Box<dyn OrdinaryLifecycleHost> {
    Box::new(Host {
        provider,
        calls,
        armed: false,
    })
}

fn wake() -> PromptWake {
    PromptWake {
        conversation_id: AgentChatConversationId("conversation-1".into()),
        run_id: AgentChatRunId("run-1".into()),
        receipt_id: ReceiptId("receipt-1".into()),
        disposition: gent_types::AgentChatPromptDisposition::Send,
    }
}

fn summary(provider: AgentChatProvider) -> AgentChatConversationSummary {
    AgentChatConversationSummary {
        account_id: None,
        conversation_id: "conversation-1".into(),
        title: None,
        recap: None,
        workspace_id: None,
        workspace_path: None,
        mcp_server_count: 0,
        mcp_server_names: Vec::new(),
        updated_at_unix_ms: 0,
        selection: selection(provider),
        selection_applies_next_turn: false,
        selection_pending: None,
        queue_delivery: None,
        containment: gent_types::Containment::Unsandboxed,
        live_turn: None,
        worktree: None,
        state: gent_types::AgentChatConversationState::default(),
        open_tasks: None,
        carried_to: None,
        carried_from: None,
        asks_user: false,
        last_turn_cause: None,
        last_turn_ended: None,
        background_work: None,
        goal: None,
        edited_files: Vec::new(),
    }
}

fn selection(provider: AgentChatProvider) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: "model".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Ask,
    }
}

struct Worker {
    remaining: usize,
    armed: bool,
}

impl OrdinaryLifecycleHost for Worker {
    fn provider(&self) -> AgentChatProvider {
        AgentChatProvider::Claude
    }

    fn arm_authority_recovery(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn wake(&mut self) -> Result<(), ()> {
        self.armed = true;
        Ok(())
    }

    fn drive(&mut self) -> Result<(), crate::ordinary_lifecycle_host::DriveFailure> {
        self.armed = false;
        self.remaining = self.remaining.saturating_sub(1);
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        self.armed || self.remaining > 0
    }
}

#[test]
fn a_host_that_finishes_its_turn_wakes_its_idle_peers_once() {
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        Box::new(Worker {
            remaining: 2,
            armed: false,
        }),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );
    assert!(router.drive_once().unwrap());
    assert!(!router.finished_work());
    assert!(!router.drive_once().unwrap());
    assert!(router.finished_work());
    router.wake_idle_hosts(false);
    assert!(!router.finished_work());
    assert!(!router.drive_once().unwrap());
    assert!(!router.finished_work());
    assert_eq!(&*codex_calls.lock().unwrap(), &["wake", "drive"]);
}

#[test]
fn a_prompt_that_fails_within_one_drive_still_wakes_idle_peers_once() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );
    router.wake_after_prompt_commit(wake()).unwrap();
    assert!(!router.drive_once().unwrap());
    assert!(router.finished_work());
    router.wake_idle_hosts(false);
    assert!(!router.drive_once().unwrap());
    assert!(!router.finished_work());
    assert_eq!(&*claude_calls.lock().unwrap(), &["wake", "drive"]);
    assert_eq!(&*codex_calls.lock().unwrap(), &["wake", "drive"]);
}

#[test]
fn hosts_that_finish_together_wake_each_other_once() {
    let claude_calls = Arc::new(Mutex::new(Vec::new()));
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&claude_calls)),
        host(AgentChatProvider::Codex, Arc::clone(&codex_calls)),
    );
    for host in &mut router.hosts {
        host.wake().unwrap();
    }
    assert!(!router.drive_once().unwrap());
    router.wake_idle_hosts(false);
    assert!(!router.drive_once().unwrap());
    assert!(!router.finished_work());
    for calls in [claude_calls, codex_calls] {
        assert_eq!(&*calls.lock().unwrap(), &["wake", "drive", "wake", "drive"]);
    }
}

#[test]
fn a_host_that_finishes_together_with_claurst_is_woken_again() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut router = router(
        AgentChatProvider::Claude,
        host(AgentChatProvider::Claude, Arc::clone(&calls)),
        host(AgentChatProvider::Codex, Arc::default()),
    );
    router.wake_after_prompt_commit(wake()).unwrap();
    assert!(!router.drive_once().unwrap());
    router.wake_idle_hosts(true);
    assert!(!router.drive_once().unwrap());
    assert_eq!(&*calls.lock().unwrap(), &["wake", "drive", "wake", "drive"]);
}

struct Unprovisioned {
    wakes: Arc<Mutex<usize>>,
}

impl OrdinaryLifecycleHost for Unprovisioned {
    fn provider(&self) -> AgentChatProvider {
        AgentChatProvider::Codex
    }

    fn arm_authority_recovery(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn wake(&mut self) -> Result<(), ()> {
        *self.wakes.lock().unwrap() += 1;
        Err(())
    }

    fn drive(&mut self) -> Result<(), crate::ordinary_lifecycle_host::DriveFailure> {
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        false
    }
}

#[test]
fn a_peer_that_cannot_start_never_fails_the_wake_of_idle_hosts() {
    let wakes = Arc::new(Mutex::new(0));
    let mut router = router(
        AgentChatProvider::Claude,
        Box::new(Worker {
            remaining: 1,
            armed: false,
        }),
        Box::new(Unprovisioned {
            wakes: Arc::clone(&wakes),
        }),
    );
    assert!(!router.drive_once().unwrap());
    assert!(router.finished_work());
    router.wake_idle_hosts(false);
    assert!(!router.drive_once().unwrap());
    assert!(!router.finished_work());
    assert_eq!(*wakes.lock().unwrap(), 1);
}

#[derive(Debug, Default)]
struct FailingOwner {
    calls: Arc<Mutex<Vec<&'static str>>>,
    failures: Vec<LedgerError>,
}

impl PrivateLifecycleOwner for FailingOwner {
    type Wake = ();
    type Shutdown = ();
    type Escalation = ();
    type Error = gent_runtime::RuntimeError;

    fn wake(&mut self) -> Result<Self::Wake, Self::Error> {
        if let Some(failure) = self.failures.pop() {
            self.calls.lock().unwrap().push("failed");
            return Err(failure.into());
        }
        self.calls.lock().unwrap().push("wake");
        Ok(())
    }

    fn request_shutdown(&mut self) -> Result<Self::Shutdown, Self::Error> {
        Ok(())
    }

    fn escalate_shutdown(&mut self) -> Result<Self::Escalation, Self::Error> {
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        false
    }
}

type Calls = Arc<Mutex<Vec<&'static str>>>;

fn failing_router(failure: LedgerError) -> (OrdinaryPublicLifecycleRouter<Ledger>, Calls, Calls) {
    let owner = FailingOwner {
        failures: vec![failure],
        ..FailingOwner::default()
    };
    let claude_calls = Arc::clone(&owner.calls);
    let mut claude =
        OrdinaryProviderHost::new(AgentChatProvider::Claude, ProviderLifecycleHost::new(owner));
    claude.wake().unwrap();
    let codex_calls = Arc::new(Mutex::new(Vec::new()));
    let mut codex = host(AgentChatProvider::Codex, Arc::clone(&codex_calls));
    codex.wake().unwrap();
    (
        router(AgentChatProvider::Claude, Box::new(claude), codex),
        claude_calls,
        codex_calls,
    )
}

#[test]
fn temporary_storage_failures_leave_peer_providers_running_and_retry_the_owner() {
    for failure in [
        LedgerError::Busy("database is locked".into()),
        LedgerError::storage_full(),
    ] {
        let (mut router, claude_calls, codex_calls) = failing_router(failure);
        assert!(router.drive_once().unwrap());
        assert_eq!(&*claude_calls.lock().unwrap(), &["failed"]);
        assert_eq!(&*codex_calls.lock().unwrap(), &["wake", "drive"]);
        assert!(!router.drive_once().unwrap());
        assert_eq!(&*claude_calls.lock().unwrap(), &["failed", "wake"]);
    }
}

#[test]
fn a_storage_failure_stops_the_cadence_with_its_cause() {
    let (mut router, _, _) = failing_router(LedgerError::Storage("disk I/O error".into()));

    let Err(OrdinaryLifecycleRouterError::DriveFailed(provider, cause)) = router.drive_once()
    else {
        panic!("a storage failure must stop the cadence");
    };
    assert_eq!(provider, AgentChatProvider::Claude);
    assert!(cause.contains("disk I/O error"), "{cause}");
}
