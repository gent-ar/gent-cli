use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gent_ports::{AgentChatReadLedger, LedgerError};
use gent_runtime::AgentChatReadService;
use gent_types::{
    AgentChatConversationDetail, AgentChatConversationId, AgentChatConversationSummary,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRun, AgentChatRunId,
    AgentChatRunState, AgentChatSelection, NormalizedTranscriptPage, ReceiptId,
};

use crate::agent_chat_api::{PromptCommitWake, PromptWake};
use crate::ordinary_lifecycle_cadence::{
    AsyncOrdinaryLifecycleHost, OrdinaryLifecycleCadence, OrdinaryPromptIngress, pair,
};
use crate::ordinary_lifecycle_control::{OrdinaryLifecycleControl, OrdinaryLifecyclePhase};
use crate::ordinary_lifecycle_router::{OrdinaryLifecycleHost, OrdinaryPublicLifecycleRouter};
use async_trait::async_trait;

#[derive(Clone)]
struct Ledger(AgentChatProvider);

impl AgentChatReadLedger for Ledger {
    fn read_agent_chat_summary(
        &self,
        _: &str,
    ) -> Result<AgentChatConversationSummary, LedgerError> {
        Ok(summary(self.0))
    }

    fn read_agent_chat_detail(&self, _: &str) -> Result<AgentChatConversationDetail, LedgerError> {
        Ok(AgentChatConversationDetail {
            summary: summary(self.0),
            current_run_id: "run".into(),
            runs: vec![AgentChatRun {
                account_id: None,
                run_id: "run-1".into(),
                parent_run_id: None,
                selection: selection(self.0),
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

#[derive(Default)]
struct HostState {
    armed: bool,
    active_passes: usize,
}

#[derive(Clone)]
struct Host {
    provider: AgentChatProvider,
    events: Arc<Mutex<Vec<&'static str>>>,
    state: Arc<Mutex<HostState>>,
    delay: Duration,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct AsyncHost {
    events: Arc<Mutex<Vec<&'static str>>>,
    interrupts: Arc<Mutex<Vec<String>>>,
    active: bool,
    stopping: bool,
}

#[async_trait]
impl AsyncOrdinaryLifecycleHost for AsyncHost {
    async fn activate_recovery(&mut self) -> Result<(), String> {
        self.events.lock().unwrap().push("recovery");
        Ok(())
    }

    async fn drive_once(&mut self) -> Result<bool, crate::ordinary_lifecycle_host::DriveFailure> {
        self.events.lock().unwrap().push("drive");
        let active = self.active;
        self.active = false;
        Ok(active)
    }

    async fn begin_shutdown_after_recovery(&mut self) -> Result<(), String> {
        self.stopping = true;
        Ok(())
    }

    async fn interrupt_claurst_run(&mut self, run_id: &str) -> Result<(), String> {
        self.interrupts.lock().unwrap().push(run_id.into());
        Ok(())
    }

    async fn interrupt_claurst_turn(&mut self, run_id: &str, turn_id: &str) -> Result<(), String> {
        self.interrupts
            .lock()
            .unwrap()
            .push(format!("{run_id}/{turn_id}"));
        Ok(())
    }

    fn warm_claurst(&mut self, conversation_id: &str, run_id: &str) {
        self.interrupts
            .lock()
            .unwrap()
            .push(format!("warm:{conversation_id}:{run_id}"));
    }

    fn shutdown_complete(&self) -> bool {
        self.stopping && !self.active
    }

    fn is_idle(&self) -> bool {
        !self.active
    }
}

impl OrdinaryLifecycleHost for Host {
    fn provider(&self) -> AgentChatProvider {
        self.provider
    }

    fn arm_authority_recovery(&mut self) -> Result<(), ()> {
        self.state.lock().unwrap().armed = true;
        self.events.lock().unwrap().push("recovery");
        Ok(())
    }

    fn wake(&mut self) -> Result<(), ()> {
        self.state.lock().unwrap().armed = true;
        self.events.lock().unwrap().push("wake");
        Ok(())
    }

    fn drive(&mut self) -> Result<(), crate::ordinary_lifecycle_host::DriveFailure> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        let mut state = self.state.lock().unwrap();
        state.armed = state.active_passes > 0;
        state.active_passes = state.active_passes.saturating_sub(1);
        self.events.lock().unwrap().push("drive");
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        self.state.lock().unwrap().armed
    }
}

#[path = "ordinary_lifecycle_cadence_recovery_tests.rs"]
mod recovery_tests;

#[tokio::test]
async fn repeated_wakes_never_drive_a_host_concurrently() {
    let (control, cadence, mut wake, events, _, in_flight, max_in_flight) =
        cadence(AgentChatProvider::Codex, 0, Duration::from_millis(80));
    let task = tokio::spawn(cadence.run());
    wait_for(&events, 2).await;
    wait_for_ready(&control).await;
    events.lock().unwrap().clear();

    wake.wake_after_prompt_commit(prompt()).unwrap();
    wait_for_in_flight(&in_flight).await;
    let mut repeated_wake = wake.clone();
    let wake_task = tokio::task::spawn_blocking(move || {
        repeated_wake.wake_after_prompt_commit(prompt()).unwrap();
    });
    wait_for(&events, 4).await;
    wake_task.await.unwrap();
    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
    task.abort();
}

type CadenceParts = (
    OrdinaryLifecycleControl,
    OrdinaryLifecycleCadence<Ledger>,
    OrdinaryPromptIngress<Ledger>,
    Arc<Mutex<Vec<&'static str>>>,
    Arc<Mutex<Vec<&'static str>>>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
);

fn cadence(provider: AgentChatProvider, active_passes: usize, delay: Duration) -> CadenceParts {
    let events = Arc::new(Mutex::new(Vec::new()));
    let other_events = Arc::new(Mutex::new(Vec::new()));
    let selected = host(provider, active_passes, delay, Arc::clone(&events));
    let in_flight = Arc::clone(&selected.in_flight);
    let max_in_flight = Arc::clone(&selected.max_in_flight);
    let router = Arc::new(Mutex::new(
        OrdinaryPublicLifecycleRouter::new(
            AgentChatReadService::new(Ledger(provider)),
            vec![
                Box::new(host(
                    AgentChatProvider::Claude,
                    0,
                    delay,
                    Arc::clone(&other_events),
                )),
                Box::new(selected),
            ],
        )
        .unwrap(),
    ));
    let (control, wake, cadence) = pair(router);
    (
        control,
        cadence,
        wake,
        events,
        other_events,
        in_flight,
        max_in_flight,
    )
}

fn host(
    provider: AgentChatProvider,
    active_passes: usize,
    delay: Duration,
    events: Arc<Mutex<Vec<&'static str>>>,
) -> Host {
    Host {
        provider,
        events,
        state: Arc::new(Mutex::new(HostState {
            armed: false,
            active_passes,
        })),
        delay,
        in_flight: Arc::new(AtomicUsize::new(0)),
        max_in_flight: Arc::new(AtomicUsize::new(0)),
    }
}

async fn wait_for(events: &Arc<Mutex<Vec<&'static str>>>, length: usize) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while events.lock().unwrap().len() < length {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn wait_for_in_flight(max_in_flight: &Arc<AtomicUsize>) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while max_in_flight.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn wait_for_ready(control: &OrdinaryLifecycleControl) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while control.phase() != OrdinaryLifecyclePhase::Ready {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn prompt() -> PromptWake {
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

struct Provisioned(gent_protocol::PromptProviderProvisionState);

impl crate::prompt_provider_provision_boundary::PromptProviderProvisionPort for Provisioned {
    fn confirm(
        &self,
        _: gent_protocol::PromptProviderProvisionFrame,
        _: &dyn Fn(gent_types::ProviderInstallProgress),
    ) -> Result<gent_protocol::PromptProviderProvisionFrame, String> {
        Ok(gent_protocol::PromptProviderProvisionFrame::Result {
            receipt: gent_types::Receipt {
                receipt_id: ReceiptId("provision".into()),
                idempotency_key: "provision".into(),
                status: gent_types::ReceiptStatus::Settled,
                host_epoch: gent_types::HostEpoch(1),
            },
            prompt_receipt_id: ReceiptId("receipt-1".into()),
            conversation_id: AgentChatConversationId("conversation-1".into()),
            run_id: AgentChatRunId("run-1".into()),
            state: self.0,
        })
    }
}

fn provision_confirm() -> gent_protocol::PromptProviderProvisionFrame {
    gent_protocol::PromptProviderProvisionFrame::Confirm {
        receipt_id: ReceiptId("provision".into()),
        idempotency_key: "provision".into(),
        host_epoch: gent_types::HostEpoch(1),
        prompt_receipt_id: ReceiptId("receipt-1".into()),
        conversation_id: AgentChatConversationId("conversation-1".into()),
        run_id: AgentChatRunId("run-1".into()),
        consent_granted: true,
        reviewed_plan_digest: "a".repeat(64),
    }
}

#[tokio::test]
async fn a_completed_provider_install_wakes_its_released_prompt_without_a_restart() {
    use crate::prompt_provider_provision_boundary::PromptProviderProvisionPort;
    let (control, cadence, ingress, events, ..) =
        cadence(AgentChatProvider::Codex, 0, Duration::ZERO);
    let task = tokio::spawn(cadence.run());
    wait_for_ready(&control).await;
    wait_for(&events, 2).await;
    events.lock().unwrap().clear();

    let failed = crate::ordinary_lifecycle_cadence::wake::ProvisionedPromptWake::new(
        Arc::new(Provisioned(
            gent_protocol::PromptProviderProvisionState::Failed,
        )),
        ingress.clone(),
    );
    failed.confirm(provision_confirm(), &|_| {}).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(events.lock().unwrap().is_empty());

    let installed = crate::ordinary_lifecycle_cadence::wake::ProvisionedPromptWake::new(
        Arc::new(Provisioned(
            gent_protocol::PromptProviderProvisionState::Completed,
        )),
        ingress,
    );
    installed.confirm(provision_confirm(), &|_| {}).unwrap();
    wait_for(&events, 2).await;
    assert_eq!(events.lock().unwrap()[..2], ["wake", "drive"]);
    task.abort();
}
