use std::collections::BTreeMap;

use async_trait::async_trait;
use gent_ports::{
    AgentChatConversationConfigLedger, AgentChatPromptDispatchLedger, AgentChatReadLedger,
    AgentChatRunContextReader, AgentChatWorkspaceLedger, AttachmentLedger, ContextCompactionLedger,
    ConversationContentReader, GoalLedger, Ledger, NormalizedSessionBatchLedger,
    PendingPermissionLedger, PolicyLedger, PrivateClaurstBridge, RunCheckpointLedger,
    RunLifecycleFactLedger, TranscriptLedger,
};
use gent_runtime::{
    AgentChatPromptDispatchAuthority, AgentChatPromptDispatchService, AgentChatRunContextService,
    ConversationContextArtifactService, Coordinator,
};
use gent_types::{
    AgentChatConversationId, AgentChatPromptSaved, HostEpoch, NormalizedTranscriptAppend,
    NormalizedTranscriptKind,
};

use crate::{
    claurst_runtime_factory::{
        CLAURST_CONVERSATION_CAPACITY, ClaurstRuntimeFactory, ReadyClaurstRuntime,
    },
    ordinary_lifecycle_cadence::AsyncOrdinaryLifecycleHost,
    ordinary_lifecycle_host::DriveFailure,
    private_claurst_ingress::PrivateClaurstIngress,
};

mod background;
mod compaction;
mod drain;
use drain::display;
mod launch;
mod start;

pub(crate) trait ClaurstLifecycleLedger:
    Clone
    + std::fmt::Debug
    + Ledger
    + AgentChatPromptDispatchLedger
    + AgentChatRunContextReader
    + ConversationContentReader
    + ContextCompactionLedger
    + TranscriptLedger
    + RunCheckpointLedger
    + RunLifecycleFactLedger
    + NormalizedSessionBatchLedger
    + GoalLedger
    + PendingPermissionLedger
    + PolicyLedger
    + AttachmentLedger
    + AgentChatWorkspaceLedger
    + AgentChatConversationConfigLedger
    + AgentChatReadLedger
{
}

impl<T> ClaurstLifecycleLedger for T where
    T: Clone
        + std::fmt::Debug
        + Ledger
        + AgentChatPromptDispatchLedger
        + AgentChatRunContextReader
        + ConversationContentReader
        + ContextCompactionLedger
        + TranscriptLedger
        + RunCheckpointLedger
        + RunLifecycleFactLedger
        + NormalizedSessionBatchLedger
        + GoalLedger
        + PendingPermissionLedger
        + PolicyLedger
        + AttachmentLedger
        + AgentChatWorkspaceLedger
        + AgentChatConversationConfigLedger
        + AgentChatReadLedger
{
}

#[derive(Debug)]
struct ActivePrompt {
    saved: AgentChatPromptSaved,
    work: compaction::Work,
}

#[derive(Debug)]
pub(crate) struct ClaurstPromptLifecycle<L, B, F = ReadyClaurstRuntime> {
    ledger: L,
    dispatches: AgentChatPromptDispatchService<L>,
    contexts: AgentChatRunContextService<L>,
    artifacts: ConversationContextArtifactService<L>,
    lease_coordinator: Coordinator<L>,
    ingress: PrivateClaurstIngress<L, B>,
    runtime: std::sync::Arc<F>,
    coordinator_id: String,
    host_epoch: HostEpoch,
    active: BTreeMap<gent_ports::ClaurstSourceId, ActivePrompt>,
    storage_blocked: Option<AgentChatPromptSaved>,
    background: BTreeMap<gent_ports::ClaurstSourceId, AgentChatPromptSaved>,
    recovery_complete: bool,
    shutdown_requested: bool,
}

impl<L, B> ClaurstPromptLifecycle<L, B, ReadyClaurstRuntime>
where
    L: ClaurstLifecycleLedger,
    B: PrivateClaurstBridge,
{
    #[must_use]
    pub(crate) fn new(ledger: L, bridge: B, coordinator_id: String, host_epoch: HostEpoch) -> Self {
        Self::new_with_runtime(
            ledger,
            bridge,
            ReadyClaurstRuntime,
            coordinator_id,
            host_epoch,
        )
    }
}

impl<L, B, F> ClaurstPromptLifecycle<L, B, F>
where
    L: ClaurstLifecycleLedger,
    B: PrivateClaurstBridge,
    F: ClaurstRuntimeFactory,
{
    #[must_use]
    pub(crate) fn new_with_runtime(
        ledger: L,
        bridge: B,
        runtime: F,
        coordinator_id: String,
        host_epoch: HostEpoch,
    ) -> Self {
        Self {
            ledger: ledger.clone(),
            dispatches: AgentChatPromptDispatchService::new(
                ledger.clone(),
                AgentChatPromptDispatchAuthority::Approved,
            ),
            contexts: AgentChatRunContextService::new(ledger.clone()),
            artifacts: ConversationContextArtifactService::new(ledger.clone()),
            lease_coordinator: Coordinator::new(
                ledger.clone(),
                gent_types::CapabilitySet::default(),
            ),
            ingress: PrivateClaurstIngress::new(
                Coordinator::new(ledger.clone(), gent_types::CapabilitySet::default()),
                ledger,
                bridge,
                coordinator_id.clone(),
            ),
            runtime: std::sync::Arc::new(runtime),
            coordinator_id,
            host_epoch,
            active: BTreeMap::new(),
            storage_blocked: None,
            background: BTreeMap::new(),
            recovery_complete: false,
            shutdown_requested: false,
        }
    }

    fn record_notice(
        &self,
        saved: &AgentChatPromptSaved,
        event: &str,
        text: String,
    ) -> Result<(), DriveFailure> {
        self.ledger
            .append_normalized_transcript(
                &AgentChatConversationId(saved.message.conversation_id.clone()),
                &NormalizedTranscriptAppend {
                    event_id: format!("{event}:{}", saved.message.message_id),
                    turn_id: saved.message.turn_id.clone(),
                    run_id: saved.run_id.0.clone(),
                    kind: NormalizedTranscriptKind::Notice,
                    text,
                    is_partial: false,
                },
            )
            .map(|_| ())
            .map_err(DriveFailure::from)
    }

    fn remember_storage_failure<T>(
        &mut self,
        saved: AgentChatPromptSaved,
        result: Result<T, DriveFailure>,
    ) -> Result<T, DriveFailure> {
        if matches!(result, Err(DriveFailure::StorageFull)) {
            self.storage_blocked = Some(saved);
        }
        result
    }

    async fn settle_storage_blocked_prompt(&mut self) -> Result<(), DriveFailure> {
        let Some(saved) = self.storage_blocked.as_ref() else {
            return Ok(());
        };
        self.ledger.interrupt_agent_chat_prompt_for_storage(
            &saved.message.message_id,
            &self.coordinator_id,
            self.host_epoch,
        )?;
        if let Err(error) = self
            .runtime
            .after_prompt_failed(
                &saved.message.conversation_id,
                gent_types::ToolPhase::Interrupted,
            )
            .await
        {
            eprintln!("Claurst cleanup after storage exhaustion was incomplete: {error}");
        }
        self.storage_blocked = None;
        Ok(())
    }

    pub(crate) async fn respond_permission(
        &mut self,
        response: gent_types::PermissionDecisionResponse,
    ) -> Result<(), String> {
        self.ingress
            .respond_permission(response)
            .await
            .map_err(display)
    }

    pub(crate) async fn interrupt_run(&mut self, run_id: &str) -> Result<(), String> {
        self.interrupt(run_id, None).await
    }

    pub(crate) async fn respond_permission_with_receipt(
        &mut self,
        response: gent_types::PermissionDecisionResponse,
        receipt_id: gent_types::ReceiptId,
    ) -> Result<gent_types::Receipt, String> {
        self.ingress
            .respond_permission_with_receipt(response, receipt_id)
            .await
            .map_err(display)
    }
}

#[async_trait]
impl<L, B, F> AsyncOrdinaryLifecycleHost for ClaurstPromptLifecycle<L, B, F>
where
    L: ClaurstLifecycleLedger + 'static,
    B: PrivateClaurstBridge + Send + std::fmt::Debug,
    F: ClaurstRuntimeFactory,
{
    async fn respond_claurst_permission_with_receipt(
        &mut self,
        response: gent_types::PermissionDecisionResponse,
        receipt_id: gent_types::ReceiptId,
    ) -> Result<gent_types::Receipt, String> {
        self.respond_permission_with_receipt(response, receipt_id)
            .await
    }

    async fn interrupt_claurst_run(&mut self, run_id: &str) -> Result<(), String> {
        self.interrupt_run(run_id).await
    }
    async fn interrupt_claurst_turn(&mut self, run_id: &str, turn_id: &str) -> Result<(), String> {
        self.interrupt(run_id, Some(turn_id)).await
    }
    fn warm_claurst(&mut self, conversation_id: &str, run_id: &str) {
        self.warm(conversation_id, run_id);
    }
    async fn reap_idle(&mut self, now: std::time::Instant) -> Result<(), String> {
        self.reap(now);
        Ok(())
    }
    async fn release_conversation(&mut self, conversation_id: &str) -> Result<(), String> {
        self.release(conversation_id).await
    }
    async fn activate_recovery(&mut self) -> Result<(), String> {
        self.recovery_complete = true;
        Ok(())
    }

    async fn drive_once(&mut self) -> Result<bool, DriveFailure> {
        if !self.recovery_complete {
            return Err("Claurst lifecycle was driven before durable recovery".into());
        }
        self.settle_storage_blocked_prompt().await?;
        let progressed = self.drain_active().await? | self.drain_background().await?;
        if self.shutdown_requested {
            return Ok(progressed);
        }
        let started =
            self.active.len() < CLAURST_CONVERSATION_CAPACITY && self.claim_and_start().await?;
        Ok(progressed || started)
    }

    async fn begin_shutdown_after_recovery(&mut self) -> Result<(), String> {
        self.shutdown_requested = true;
        Ok(())
    }

    async fn respond_claurst_permission(
        &mut self,
        response: gent_types::PermissionDecisionResponse,
    ) -> Result<(), String> {
        self.respond_permission(response).await
    }

    fn shutdown_complete(&self) -> bool {
        self.shutdown_requested && self.active.is_empty() && self.storage_blocked.is_none()
    }

    fn is_idle(&self) -> bool {
        self.recovery_complete && self.active.is_empty() && self.storage_blocked.is_none()
    }
}

#[cfg(test)]
#[path = "claurst_prompt_lifecycle_compaction_tests.rs"]
mod compaction_tests;
#[cfg(test)]
#[path = "claurst_prompt_lifecycle_concurrency_tests.rs"]
mod concurrency_tests;
#[cfg(test)]
#[path = "claurst_prompt_lifecycle_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "claurst_unstarted_interrupt_tests.rs"]
mod unstarted_interrupt_tests;
