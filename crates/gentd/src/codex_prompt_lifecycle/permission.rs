use gent_drivers::{
    codex_control::{CodexControlDecision, CodexControlRequest},
    public_protocol::PublicWireFact,
};
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatRunContextReader, ConversationActivityLedger,
    ConversationContentReader, Ledger, NormalizedSessionBatchLedger, PendingPermissionLedger,
    PolicyLedger, PublicProviderResolver, TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{
    AgentChatConversationId, AgentChatDecisionId, AgentChatRunId, NormalizedLifecycleSignal,
    PermissionDecisionBinding, PermissionDecisionRequest, PermissionRequest,
    PermissionRequestDigest, ToolActivity, ToolPhase, TurnPhase,
};
use sha2::{Digest, Sha256};

use super::{CodexPromptExecution, CodexPromptLifecycle, missing_binding};

impl<L, D, R> CodexPromptLifecycle<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + NormalizedSessionBatchLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AttachmentLedger
        + gent_ports::AgentChatReadLedger
        + AgentChatRunContextReader
        + ConversationContentReader
        + gent_ports::AgentChatWorkspaceLedger
        + PendingPermissionLedger
        + PolicyLedger
        + gent_ports::AttachmentLedger
        + gent_ports::ToolSourceLedger
        + gent_ports::AgentChatConversationConfigLedger,
    D: CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    pub(super) fn record_permission_request(
        &mut self,
        run_id: &str,
        host_epoch: gent_types::HostEpoch,
        request: CodexControlRequest,
    ) -> Result<u16, RuntimeError> {
        let binding = self
            .active
            .get(run_id)
            .cloned()
            .ok_or_else(missing_binding)?;
        let ledger = self.runtime.ledger();
        let ingress = ledger.host_ingress()?;
        if ingress.epoch != host_epoch || ingress.mode != gent_ports::IngressMode::Open {
            return Err(missing_binding());
        }
        let normalized = normalized(&request);
        let policy = self
            .runtime
            .run_policy(&binding.prompt.message.conversation_id, run_id)?;
        let automatic = self
            .automatic_permission(run_id, host_epoch, &policy, &normalized)?
            .map(decision_for);
        if let Some(decision) = automatic {
            self.runner
                .respond_codex_control(run_id, &request.request_key, decision, None)
                .map_err(RuntimeError::from)?;
            self.record_wire(
                run_id,
                host_epoch,
                &PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity {
                    activity: ToolActivity {
                        tool_use_id: request.tool_use_id,
                        tool_name: request.tool_name,
                        phase: if decision == CodexControlDecision::Allow {
                            ToolPhase::Started
                        } else {
                            ToolPhase::Failed
                        },
                        output_digest: None,
                        input: request
                            .input
                            .as_ref()
                            .and_then(gent_types::operation_preview),
                        parent_tool_use_id: None,
                    },
                }),
            )?;
            return Ok(1);
        }
        let bytes = serde_json::to_vec(&normalized).map_err(|error| {
            RuntimeError::Ledger(gent_ports::LedgerError::Storage(error.to_string()))
        })?;
        ledger.save_pending_permission(&PermissionDecisionRequest {
            binding: PermissionDecisionBinding {
                decision_id: AgentChatDecisionId(request.request_key.clone()),
                request_idempotency_key: permission_idempotency_key(
                    run_id,
                    binding.turn_id(),
                    &request.request_key,
                ),
                conversation_id: AgentChatConversationId(
                    binding.prompt.message.conversation_id.clone(),
                ),
                run_id: AgentChatRunId(run_id.into()),
                turn_id: binding.turn_id().into(),
                policy_id: policy.policy_id,
                policy_revision: policy.revision,
                host_epoch,
                request_digest_sha256: PermissionRequestDigest(format!(
                    "{:x}",
                    Sha256::digest(bytes)
                )),
            },
            request: normalized,
        })?;
        let mut facts: u16 = 0;
        let root_waits = (binding.turns.place_request(false)
            == crate::provider_run_state::RequestPlacement::RootTurn)
            .then_some(PublicWireFact::Lifecycle(
                NormalizedLifecycleSignal::RootPhase {
                    phase: TurnPhase::WaitingPermission,
                },
            ));
        for fact in root_waits.into_iter().chain([PublicWireFact::Lifecycle(
            NormalizedLifecycleSignal::ToolActivity {
                activity: ToolActivity {
                    tool_use_id: request.tool_use_id,
                    tool_name: request.tool_name,
                    phase: ToolPhase::WaitingPermission,
                    output_digest: None,
                    input: request
                        .input
                        .as_ref()
                        .and_then(gent_types::operation_preview),
                    parent_tool_use_id: None,
                },
            },
        )]) {
            self.record_wire(run_id, host_epoch, &fact)?;
            facts = facts.saturating_add(1);
        }
        Ok(facts)
    }

    pub(crate) fn respond_permission(
        &self,
        run_id: &str,
        request_id: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        answers: Option<serde_json::Value>,
    ) -> Result<(), RuntimeError> {
        if !self.active.contains_key(run_id) {
            return Err(gent_ports::PublicProviderRunError::NotActive.into());
        }
        self.runner
            .respond_codex_control(run_id, request_id, decision, answers)
            .map_err(RuntimeError::from)
    }

    pub(super) fn answers_itself(
        &self,
        run_id: &str,
        host_epoch: gent_types::HostEpoch,
        request: &CodexControlRequest,
    ) -> Result<bool, RuntimeError> {
        let binding = self.active.get(run_id).ok_or_else(missing_binding)?;
        let policy = self
            .runtime
            .run_policy(&binding.prompt.message.conversation_id, run_id)?;
        Ok(self
            .automatic_permission(run_id, host_epoch, &policy, &normalized(request))?
            .is_some())
    }

    pub(super) fn automatic_permission(
        &self,
        run_id: &str,
        host_epoch: gent_types::HostEpoch,
        policy: &gent_types::PolicyRecord,
        request: &PermissionRequest,
    ) -> Result<Option<crate::permission_preflight::Automatic>, RuntimeError> {
        let binding = self.active.get(run_id).ok_or_else(missing_binding)?;
        let conversation_id = binding.prompt.message.conversation_id.as_str();
        let config = self
            .runtime
            .ledger()
            .current_conversation_config(conversation_id)?;
        let mode = self
            .runtime
            .selection_for_run(conversation_id, run_id)?
            .mode;
        let context = crate::permission_preflight::PreflightContext {
            run_id,
            conversation_id,
            disallowed: config
                .as_ref()
                .map_or(&[][..], |config| config.disallowed_tools.as_slice()),
            injection: self.runtime.internal_mcp(),
            host_epoch,
        };
        Ok(crate::permission_preflight::automatic(
            mode,
            policy,
            request,
            |effective| {
                self.runner
                    .permission_preflight(&context, effective, request)
            },
        ))
    }
}

fn normalized(request: &CodexControlRequest) -> PermissionRequest {
    PermissionRequest::new(
        request.tool_name.clone(),
        crate::permission_category::for_tool(&request.tool_name),
        request.input.clone(),
        request.child_id.clone(),
    )
}

pub(super) const fn decision_for(
    automatic: crate::permission_preflight::Automatic,
) -> CodexControlDecision {
    match automatic {
        crate::permission_preflight::Automatic::Allow => CodexControlDecision::Allow,
        crate::permission_preflight::Automatic::Deny(_) => CodexControlDecision::Deny,
    }
}

fn permission_idempotency_key(run_id: &str, turn_id: &str, request_key: &str) -> String {
    format!("codex:{run_id}:{turn_id}:{request_key}")
}

#[cfg(test)]
mod tests {
    use super::permission_idempotency_key;

    #[test]
    fn request_keys_are_scoped_to_their_run_and_turn() {
        assert_ne!(
            permission_idempotency_key("run-a", "turn-1", "0"),
            permission_idempotency_key("run-b", "turn-1", "0")
        );
        assert_ne!(
            permission_idempotency_key("run-a", "turn-1", "0"),
            permission_idempotency_key("run-a", "turn-2", "0")
        );
    }
}
