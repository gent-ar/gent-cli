//! Dormant, separately approved public-driver composition edge; `main` never constructs it.
use crate::provider_effects::ProviderEffectDispatcher;
use gent_ports::{
    ActiveGoalResolver, AgentChatPromptDispatchLedger, AgentChatReadLedger,
    ConversationActivityLedger, Ledger, PublicProviderResolver, PublicProviderRunner,
    TranscriptLedger,
};
use gent_runtime::{
    AgentChatPromptDispatchService, AgentChatReadService, AgentChatTranscriptIngress,
    ProviderActivityIngress, PublicRunService, RuntimeError,
};
use gent_types::{AgentChatSelection, GoalProjection, HostEpoch};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) use composition::DriverCompatibilityAuthorizer;
pub(crate) use session::NormalizedSessionFact;
pub(crate) use types::{PublicDriverFact, PublicDriverFactResult, PublicDriversRuntimeError};

/// A fully injected, authority-gated runtime deliberately absent from `RuntimeFacade`.
#[derive(Debug)]
pub(crate) struct PublicDriversRuntime<L, D, R> {
    ledger: L,
    runs: Arc<PublicRunService<L, D, DriverCompatibilityAuthorizer, R>>,
    runner: D,
    effects: ProviderEffectDispatcher<L>,
    activity: ProviderActivityIngress<L>,
    transcripts: AgentChatTranscriptIngress<L>,
    dispatches: AgentChatPromptDispatchService<L>,
    reads: AgentChatReadService<L>,
    pub(crate) contexts: context::RunContextProjection<L>,
    goal_resolver: Option<Arc<dyn ActiveGoalResolver>>,
    attachment_root: Option<PathBuf>,
    codex_attachment_root: Option<PathBuf>,
    internal_mcp: Option<crate::standalone_mcp_config::InjectedInternalMcp>,
}
impl<L, D, R> PublicDriversRuntime<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + AgentChatPromptDispatchLedger,
    D: PublicProviderRunner + Clone,
    R: PublicProviderResolver,
{
    pub(crate) fn with_internal_mcp(
        mut self,
        injection: Option<crate::standalone_mcp_config::InjectedInternalMcp>,
    ) -> Self {
        self.internal_mcp = injection;
        self
    }
    pub(crate) fn internal_mcp(
        &self,
    ) -> Option<&crate::standalone_mcp_config::InjectedInternalMcp> {
        self.internal_mcp.as_ref()
    }

    #[must_use]
    pub(crate) fn with_active_goal_resolver(
        mut self,
        resolver: Arc<dyn ActiveGoalResolver>,
    ) -> Self {
        self.goal_resolver = Some(resolver);
        self
    }

    pub(crate) fn with_launch_observer(
        mut self,
        observer: Arc<dyn gent_runtime::PromptLaunchObserver>,
    ) -> Self {
        self.dispatches = self.dispatches.observed_by(observer);
        self
    }

    pub(crate) fn with_attachment_roots(
        mut self,
        attachment_root: PathBuf,
        codex_attachment_root: PathBuf,
    ) -> Self {
        self.attachment_root = Some(attachment_root);
        self.codex_attachment_root = Some(codex_attachment_root);
        self
    }

    /// Resolves fresh goal context immediately before a daemon-owned provider turn.
    pub(crate) fn active_goal_for(
        &self,
        conversation_id: &str,
    ) -> Result<Option<GoalProjection>, RuntimeError> {
        self.goal_resolver.as_ref().map_or(Ok(None), |resolver| {
            resolver
                .resolve_active_goal(conversation_id)
                .map_err(RuntimeError::from)
        })
    }

    /// Returns the only process lifecycle service constructed by this authority profile.
    #[must_use]
    pub(crate) fn runs(&self) -> &Arc<PublicRunService<L, D, DriverCompatibilityAuthorizer, R>> {
        &self.runs
    }

    /// Returns the exact clone shared with the durable public-run service.
    #[must_use]
    pub(crate) fn runner(&self) -> D {
        self.runner.clone()
    }

    #[must_use]
    pub(crate) fn ledger(&self) -> L {
        self.ledger.clone()
    }

    pub(crate) fn end_background_commands(
        &self,
        run_id: &str,
        phase: gent_types::ToolPhase,
    ) -> Result<(), RuntimeError> {
        gent_ports::RunLifecycleFactLedger::end_run_background_tools(&self.ledger, run_id, phase)
            .map_err(RuntimeError::from)
    }

    pub(crate) fn attachment_roots(&self) -> Result<(PathBuf, PathBuf), RuntimeError> {
        self.attachment_root
            .clone()
            .zip(self.codex_attachment_root.clone())
            .ok_or_else(|| {
                gent_ports::PublicProviderRunError::Failed(
                    "provider attachment delivery is unavailable".into(),
                )
                .into()
            })
    }

    /// Persists one runner-owned source fact through its matching durable ingress.
    pub(crate) fn record(
        &self,
        run_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        fact: PublicDriverFact,
    ) -> Result<PublicDriverFactResult, RuntimeError> {
        match fact {
            PublicDriverFact::SessionEffect { event_id, effect } => self
                .effects
                .record(event_id, run_id, coordinator_id, host_epoch, &effect)
                .map(PublicDriverFactResult::Lifecycle),
            PublicDriverFact::PublicWire { event_id, fact } => self
                .effects
                .record_public_wire_fact(event_id, run_id, coordinator_id, host_epoch, &fact)
                .map(PublicDriverFactResult::Lifecycle),
            PublicDriverFact::Activity(activity) => self
                .activity
                .record(coordinator_id, activity)
                .map(PublicDriverFactResult::Activity),
            PublicDriverFact::Transcript(append) => self
                .transcripts
                .append(&append)
                .map(PublicDriverFactResult::Transcript),
        }
    }
}

impl<L, D, R> PublicDriversRuntime<L, D, R>
where
    L: gent_ports::ToolSourceLedger + gent_ports::AgentChatWorkspaceLedger,
{
    pub(crate) fn validate_tool_sources_for_run(
        &self,
        conversation_id: &str,
        run_id: &str,
        source_ids: &[String],
    ) -> Result<Vec<gent_types::ToolSourceRecord>, RuntimeError> {
        let workspace = self.workspace_for_run(conversation_id, run_id)?;
        source_ids
            .iter()
            .map(|source_id| {
                let source = self.ledger.find_tool_source(source_id)?.ok_or_else(|| {
                    gent_ports::LedgerError::Invariant(
                        "selected MCP tool source does not exist".into(),
                    )
                })?;
                if source.workspace_id != workspace.workspace_id
                    || source.kind != gent_types::ToolSourceKind::McpServer
                {
                    return Err(gent_ports::LedgerError::Invariant(
                        "selected tool source is not available in this workspace".into(),
                    )
                    .into());
                }
                Ok(source)
            })
            .collect()
    }
}

impl<L, D, R> PublicDriversRuntime<L, D, R>
where
    L: gent_ports::AgentChatWorkspaceLedger,
{
    /// Resolves the one daemon-canonical workspace bound to the exact durable run.
    pub(crate) fn workspace_for_run(
        &self,
        conversation_id: &str,
        run_id: &str,
    ) -> Result<gent_types::WorkspaceRecord, RuntimeError> {
        self.ledger
            .agent_chat_workspace_for_run(conversation_id, run_id)
            .map_err(RuntimeError::from)
    }
}
impl<L, D, R> PublicDriversRuntime<L, D, R>
where
    L: gent_ports::PolicyLedger + gent_ports::AgentChatConversationConfigLedger,
{
    pub(crate) fn conversation_policy(
        &self,
        conversation_id: &str,
        workspace_id: &str,
    ) -> Result<gent_types::PolicyRecord, RuntimeError> {
        crate::permission_workspace::policy_for_conversation(
            &self.ledger,
            conversation_id,
            workspace_id,
        )
        .map_err(RuntimeError::from)
    }

    pub(crate) fn run_policy(
        &self,
        conversation_id: &str,
        run_id: &str,
    ) -> Result<gent_types::PolicyRecord, RuntimeError>
    where
        L: gent_ports::AgentChatWorkspaceLedger,
    {
        let workspace = self.workspace_for_run(conversation_id, run_id)?;
        self.conversation_policy(conversation_id, &workspace.workspace_id)
    }
}

impl<L: AgentChatReadLedger, D, R> PublicDriversRuntime<L, D, R> {
    pub(crate) fn selection_for_run(
        &self,
        conversation_id: &str,
        run_id: &str,
    ) -> Result<AgentChatSelection, RuntimeError> {
        self.reads.run_selection(conversation_id, run_id)
    }
}

#[path = "public_driver_runtime_composition.rs"]
mod composition;
mod context;
mod dispatch;
pub(crate) mod run_failure;
pub(crate) mod session;
mod types;

#[cfg(test)]
#[path = "public_driver_runtime_tests.rs"]
mod tests;
