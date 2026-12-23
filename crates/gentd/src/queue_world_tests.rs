use std::collections::{BTreeMap, BTreeSet};

use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptDispatchLedger, AgentChatReadLedger,
    AgentChatWorkspaceLedger, GoalLedger, Ledger,
};
use gent_runtime::{AgentChatReadService, Coordinator, RuntimeError};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptSaved, AgentChatProvider, AgentChatRunId, AgentChatSelection, CapabilitySet,
    GoalStatus, HostEpoch, ReceiptId, TurnPhase, WorkspaceRecord,
};
use serde_json::Value;

use super::model::{ModelResolver, ModelRunner};
use crate::agent_chat_api::{PromptCommitWake, PromptWake};
use crate::approved_claude_host::ApprovedClaudeHost;
use crate::approved_codex_host::ApprovedCodexHost;
use crate::goal_pursuit_host::test_support::GoalDriver;
use crate::ordinary_lifecycle_router::{OrdinaryProviderHost, OrdinaryPublicLifecycleRouter};
use crate::private_lifecycle_loop::PrivateLifecycleOwner;
use crate::provider_lifecycle_host::ProviderLifecycleHost;
use crate::public_driver_runtime::PublicDriversRuntime;

type Claude = ApprovedClaudeHost<SqliteLedger, ModelRunner, ModelResolver>;
type Codex = ApprovedCodexHost<SqliteLedger, ModelRunner, ModelResolver>;

struct Owner<H>(H);

macro_rules! owner {
    ($host:ty) => {
        impl PrivateLifecycleOwner for Owner<$host> {
            type Wake = ();
            type Shutdown = ();
            type Escalation = ();
            type Error = RuntimeError;

            fn wake(&mut self) -> Result<(), RuntimeError> {
                self.0.tick().map(|_| ())
            }
            fn request_shutdown(&mut self) -> Result<(), RuntimeError> {
                Ok(())
            }
            fn escalate_shutdown(&mut self) -> Result<(), RuntimeError> {
                Ok(())
            }
            fn needs_drive(&self) -> bool {
                self.0.needs_drive()
            }
            fn interrupt_run(&mut self, run_id: &str) -> Result<(), ()> {
                self.0.interrupt(run_id).map_err(|_| ())
            }
            fn interrupt_turn(&mut self, run_id: &str, turn_id: &str) -> Result<(), ()> {
                self.0.interrupt_turn(run_id, turn_id).map_err(|_| ())
            }
        }
    };
}
owner!(Claude);
owner!(Codex);

pub(super) struct World {
    pub(super) ledger: SqliteLedger,
    pub(super) epoch: HostEpoch,
    pub(super) conversation: AgentChatConversationId,
    pub(super) runner: ModelRunner,
    pub(super) router: OrdinaryPublicLifecycleRouter<SqliteLedger>,
    pub(super) queued: Vec<AgentChatPromptSaved>,
    pub(super) jumped: BTreeSet<String>,
    pub(super) stopped: BTreeSet<String>,
    pub(super) earlier_epochs: Vec<Vec<String>>,
    pub(super) actions: u64,
    accounts: BTreeMap<&'static str, String>,
}

pub(super) fn selection(provider: AgentChatProvider, model: &str) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: model.into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

fn router(
    ledger: &SqliteLedger,
    epoch: HostEpoch,
    runner: &ModelRunner,
) -> OrdinaryPublicLifecycleRouter<SqliteLedger> {
    let runtime = |profile, compatibility| {
        PublicDriversRuntime::new(
            profile,
            Coordinator::new(ledger.clone(), CapabilitySet::default()),
            ledger.clone(),
            compatibility,
            runner.clone(),
            ModelResolver,
        )
        .unwrap()
    };
    let claude = crate::claude_prompt_lifecycle_tests::compatibility();
    let codex = crate::codex_prompt_lifecycle_tests::compatibility();
    let coordinator = format!("gentd-{}", epoch.0);
    let claude = ApprovedClaudeHost::new(
        runtime(
            crate::claude_prompt_lifecycle_tests::profile(&claude),
            claude,
        ),
        coordinator.clone(),
        epoch,
        2,
        None,
    );
    let codex = ApprovedCodexHost::new(
        runtime(crate::codex_prompt_lifecycle_tests::profile(&codex), codex),
        coordinator,
        epoch,
        2,
    );
    let mut router = OrdinaryPublicLifecycleRouter::new(
        AgentChatReadService::new(ledger.clone()),
        vec![
            Box::new(OrdinaryProviderHost::new(
                AgentChatProvider::Claude,
                ProviderLifecycleHost::new(Owner(claude)),
            )),
            Box::new(OrdinaryProviderHost::new(
                AgentChatProvider::Codex,
                ProviderLifecycleHost::new(Owner(codex)),
            )),
        ],
    )
    .unwrap();
    router.activate_recovery().unwrap();
    router
}

impl World {
    pub(super) fn new() -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        let epoch = HostEpoch(1);
        let conversation = AgentChatConversationId("conversation".into());
        ledger
            .create_agent_chat_conversation_in_workspace(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId("create".into()),
                    idempotency_key: "create".into(),
                    host_epoch: epoch,
                    conversation_id: conversation.clone(),
                    run_id: AgentChatRunId("run-first".into()),
                    selection: selection(AgentChatProvider::Claude, "model-a"),
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            )
            .unwrap();
        let runner = ModelRunner::default();
        Self {
            router: router(&ledger, epoch, &runner),
            ledger,
            epoch,
            conversation,
            runner,
            queued: Vec::new(),
            jumped: BTreeSet::new(),
            stopped: BTreeSet::new(),
            earlier_epochs: Vec::new(),
            actions: 0,
            accounts: BTreeMap::new(),
        }
    }

    pub(super) fn restart(&mut self) {
        self.ledger.close_ingress(self.epoch).unwrap();
        self.epoch = self.ledger.fence_and_open(self.epoch).unwrap().epoch;
        let ended = std::mem::take(&mut self.runner);
        self.earlier_epochs.push(ended.provider().consumed.clone());
        self.router = router(&self.ledger, self.epoch, &self.runner);
    }

    pub(super) fn drive(&mut self) -> bool {
        let active = self.router.drive_once().unwrap();
        let finished = self.router.finished_work();
        if finished {
            self.router.wake_idle_hosts(false);
        }
        active || finished
    }

    pub(super) fn settle(&mut self, seed: u64) {
        self.pause_goal();
        for _ in 0..400 {
            let running = self.runner.provider().running();
            if let Some(run) = running {
                while self.runner.provider().take(&run) {}
                self.runner.provider().end(&run, TurnPhase::Ready);
            }
            if !self.drive() {
                return;
            }
        }
        panic!("seed {seed}: the conversation never becomes idle");
    }

    pub(super) fn release_and_wake(&mut self, saved: &AgentChatPromptSaved) {
        self.ledger
            .release_agent_chat_prompt_after_readiness(
                &saved.message.message_id,
                &saved.run_id,
                self.epoch,
            )
            .unwrap();
        self.wake(saved);
    }

    pub(super) fn wake(&mut self, saved: &AgentChatPromptSaved) {
        let run_id = self
            .ledger
            .read_agent_chat_detail(&self.conversation.0)
            .unwrap()
            .current_run_id;
        self.router
            .wake_after_prompt_commit(PromptWake {
                conversation_id: self.conversation.clone(),
                run_id: AgentChatRunId(run_id),
                receipt_id: saved.receipt.receipt_id.clone(),
                disposition: saved.disposition,
            })
            .unwrap();
    }

    pub(super) fn provider_of(&self, run: &AgentChatRunId) -> AgentChatProvider {
        AgentChatReadService::new(self.ledger.clone())
            .run_selection(&self.conversation.0, &run.0)
            .unwrap()
            .provider
    }

    pub(super) fn account(&mut self, provider: AgentChatProvider) -> String {
        let name = if provider == AgentChatProvider::Claude {
            "claude"
        } else {
            "codex"
        };
        let (ledger, epoch) = (&self.ledger, self.epoch);
        self.accounts
            .entry(name)
            .or_insert_with(|| {
                ledger
                    .add_provider_account(
                        &ReceiptId(format!("account-{name}")),
                        epoch,
                        provider,
                        name,
                    )
                    .unwrap()
                    .1
                    .account_id
            })
            .clone()
    }

    pub(super) fn start_goal(&mut self) {
        let driver = GoalDriver::new(&self.ledger, &self.conversation);
        let active = self
            .ledger
            .current_goal(&self.conversation.0)
            .unwrap()
            .is_some_and(|goal| goal.status == GoalStatus::Active);
        if !active {
            self.actions += 1;
            driver.set(&format!("objective {}", self.actions), self.epoch);
        }
        driver.tick(&mut self.router, self.epoch, 2_000 + self.actions);
    }

    pub(super) fn pause_goal(&self) {
        GoalDriver::new(&self.ledger, &self.conversation)
            .goals
            .stop(&self.conversation, self.epoch, 2_000 + self.actions)
            .unwrap();
    }

    pub(super) fn facts(&self) -> Vec<Value> {
        let mut facts = Vec::new();
        let mut after = 0;
        loop {
            let page = self
                .ledger
                .agent_chat_projection_page(&self.conversation, after, 100)
                .unwrap();
            for event in page.events {
                after = event.cursor;
                if event.kind == "activity" {
                    facts.push(event.payload["activity"].clone());
                }
            }
            if page.next_after_cursor.is_none() {
                return facts;
            }
        }
    }
}
