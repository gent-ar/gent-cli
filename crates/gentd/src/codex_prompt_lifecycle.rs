use crate::provider_run_state::TurnSettlement;
use crate::public_driver_runtime::PublicDriversRuntime;
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger, PendingPermissionLedger, PolicyLedger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::{AgentChatPromptDispatchResult, RuntimeError};
use gent_types::{AgentChatPromptSaved, DurableTurnPhase, HostEpoch};
use std::collections::BTreeMap;
mod containment;
mod execution;
mod interrupt;
mod launch;
mod permission;
mod permission_queue;
#[path = "codex_prompt_lifecycle_phase.rs"]
mod phase;
mod poll;
mod prewarm;
mod provider_turn;
mod record;
mod recovery;
mod scheduler;
mod selection;
mod start;
mod steer;
mod warm_pool;
pub(crate) use execution::CodexPromptExecution;
pub(crate) use scheduler::{CodexLifecycleTick, CodexPollBatch};
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CodexPromptDispatchOutcome {
    Denied,
    Busy,
    Empty,
    Started { run_id: String },
    Unprovable { run_id: String },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CodexPromptPoll {
    pub facts: u16,
    pub exited: bool,
}
#[derive(Clone, Debug)]
pub(super) struct Binding {
    prompt: AgentChatPromptSaved,
    sequence: u64,
    turns: crate::provider_run_state::RunTurns,
    steers: Vec<AgentChatPromptSaved>,
    steer_retry_at: Option<std::time::Instant>,
    unsent_interrupt: Option<String>,
    upgraded: bool,
    last_dispatch: u64,
    idle_since: Option<std::time::Instant>,
    awaits_first_input: bool,
    permission: gent_types::PolicyRecord,
    subagents: Option<gent_types::SubagentModel>,
    reconsidered_revision: Option<u64>,
    queued_permissions:
        std::collections::VecDeque<gent_drivers::codex_control::CodexControlRequest>,
    selection: crate::provider_run_state::live_selection::LiveSelection,
    edits: crate::agent_chat_checkpoint_api::file_edit_capture::CodexEdits,
}
impl Binding {
    fn liveness(&self) -> crate::provider_run_state::RunLiveness {
        self.turns.liveness(!self.steers.is_empty())
    }

    fn turn_id(&self) -> &str {
        self.turns
            .provider_turn()
            .unwrap_or(&self.prompt.message.turn_id)
    }
}
#[derive(Debug)]
pub(crate) struct CodexPromptLifecycle<L, D, R> {
    runtime: PublicDriversRuntime<L, D, R>,
    runner: D,
    coordinator_id: String,
    active: BTreeMap<String, Binding>,
    storage_blocked: Option<(String, String)>,
    claimed_last: bool,
    warm: BTreeMap<String, prewarm::WarmBinding>,
    warm_failures: crate::provider_warm_pool::WarmFailures,
    summaries: Option<crate::conversation_summary_log::SummaryQueue>,
    compaction_notices: std::collections::BTreeSet<String>,
    warm_capacity: usize,
    dispatches: u64,
    selection_requests: u64,
}
impl<L, D, R> CodexPromptLifecycle<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + NormalizedSessionBatchLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AgentChatReadLedger
        + gent_ports::AgentChatRunContextReader
        + gent_ports::ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    #[must_use]
    pub(crate) fn new(runtime: PublicDriversRuntime<L, D, R>, coordinator_id: String) -> Self {
        let runner = runtime.runner();
        Self {
            runtime,
            runner,
            coordinator_id,
            active: BTreeMap::new(),
            storage_blocked: None,
            claimed_last: false,
            warm: BTreeMap::new(),
            warm_failures: crate::provider_warm_pool::WarmFailures::default(),
            summaries: None,
            compaction_notices: std::collections::BTreeSet::new(),
            warm_capacity: 1,
            dispatches: 0,
            selection_requests: 0,
        }
    }

    pub(crate) fn with_warm_capacity(mut self, capacity: usize) -> Self {
        self.warm_capacity = capacity.max(1);
        self
    }

    pub(crate) fn with_summaries(
        mut self,
        summaries: crate::conversation_summary_log::SummaryQueue,
    ) -> Self {
        self.summaries = Some(summaries);
        self
    }
    pub(crate) fn dispatch_next(
        &mut self,
        host_epoch: HostEpoch,
    ) -> Result<CodexPromptDispatchOutcome, RuntimeError> {
        let excluded_run_ids = self
            .active
            .keys()
            .filter(|run_id| {
                self.active
                    .get(*run_id)
                    .is_some_and(|binding| !binding.liveness().accepts_prompt())
            })
            .cloned()
            .map(gent_types::AgentChatRunId)
            .collect::<Vec<_>>();
        let claim = self.runtime.claim_prompt_excluding_runs(
            &self.coordinator_id,
            host_epoch,
            gent_types::AgentChatProvider::Codex,
            &excluded_run_ids,
        )?;
        self.claimed_last = matches!(claim, AgentChatPromptDispatchResult::Claimed(_));
        match claim {
            AgentChatPromptDispatchResult::DeniedObserver => Ok(CodexPromptDispatchOutcome::Denied),
            AgentChatPromptDispatchResult::Empty => Ok(CodexPromptDispatchOutcome::Empty),
            AgentChatPromptDispatchResult::Claimed(prompt) => {
                let result = self.dispatch_claimed(&prompt, host_epoch);
                if result
                    .as_ref()
                    .err()
                    .is_some_and(crate::public_driver_runtime::run_failure::storage_full)
                {
                    self.storage_blocked =
                        Some((prompt.run_id.0.clone(), prompt.message.message_id.clone()));
                }
                result
            }
        }
    }

    fn dispatch_claimed(
        &mut self,
        prompt: &AgentChatPromptSaved,
        host_epoch: HostEpoch,
    ) -> Result<CodexPromptDispatchOutcome, RuntimeError> {
        let held = match self.adopt_warm(prompt) {
            Ok(held) => held,
            Err(error) => return self.fail_dispatch(prompt, host_epoch, error),
        };
        match self.runner.refresh_codex_mcp_config(&prompt.run_id.0) {
            Ok(true) => {
                self.active.remove(&prompt.run_id.0);
            }
            Ok(false) => {}
            Err(error) => return self.fail_dispatch(prompt, host_epoch, error.into()),
        }
        if let Err(error) = self.release_outdated_session(&prompt.run_id.0) {
            return self.fail_dispatch(prompt, host_epoch, error);
        }
        let active_run = self.active.get(&prompt.run_id.0);
        let reuses_settled_session = active_run
            .is_some_and(|binding| binding.liveness().accepts_prompt())
            && self.runner.has_codex_session(&prompt.run_id.0);
        if active_run.is_some() && !reuses_settled_session {
            self.runtime.release_prompt_claim(
                &prompt.message.message_id,
                &self.coordinator_id,
                host_epoch,
            )?;
            return Ok(CodexPromptDispatchOutcome::Busy);
        }
        if !reuses_settled_session {
            self.make_room_for(prompt)?;
        }
        let outcome = start::prompt(
            &self.runtime,
            &self.runner,
            &self.coordinator_id,
            &mut self.active,
            prompt.clone(),
            host_epoch,
        )
        .or_else(|error| self.fail_dispatch(prompt, host_epoch, error));
        self.mark_dispatched(&prompt.run_id.0);
        self.flush_held(&prompt.run_id.0, host_epoch, held)?;
        outcome
    }
    fn settle_if_open(
        &mut self,
        run_id: &str,
        host_epoch: HostEpoch,
        phase: DurableTurnPhase,
    ) -> Result<(), RuntimeError> {
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        let prompt_open = binding.turns.prompt_open();
        binding.turns.settle_open(&TurnSettlement {
            runtime: &self.runtime,
            coordinator_id: &self.coordinator_id,
            message_id: &binding.prompt.message.message_id,
            host_epoch,
            phase,
        })?;
        if prompt_open
            && phase == DurableTurnPhase::Completed
            && let Some(summaries) = &self.summaries
        {
            summaries.completed(&binding.prompt.message);
        }
        Ok(())
    }

    fn release_failed_session(&mut self, run_id: &str) -> Result<(), RuntimeError> {
        let binding = self.active.get_mut(run_id).ok_or_else(missing_binding)?;
        if binding.turns.releasing() {
            return Ok(());
        }
        self.runner.signal_codex_process(
            run_id,
            gent_drivers::interrupt::ProcessTreeSignal::Terminate,
        )?;
        binding.turns.begin_release();
        Ok(())
    }
}
#[path = "codex_prompt_lifecycle_error.rs"]
mod error;
use error::missing_binding;
