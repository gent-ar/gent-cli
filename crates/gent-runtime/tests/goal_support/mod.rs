use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, ConversationActivityLedger,
    ConversationLedger, ConversationLinkLedger, Ledger, NormalizedSessionBatchLedger,
    PendingPermissionLedger,
};
use gent_runtime::{
    AgentChatConversationAuthority, AgentChatConversationRequest, AgentChatConversationResult,
    AgentChatConversationService, GoalAuthority, GoalContinuationAdmission, GoalContinuationWake,
    GoalPursuitService, GoalPursuitTick, GoalResult, GoalService,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId,
    AgentChatSelection, ConversationActivityFact, ConversationActivityScope, DurableTurnPhase,
    GoalRecord, HostEpoch, ReceiptId, ToolActivity, ToolPhase, WorkPhase, WorkspaceRecord,
};

pub struct Harness {
    pub directory: tempfile::TempDir,
    pub ledger: SqliteLedger,
    pub epoch: HostEpoch,
    pub conversation: AgentChatConversationId,
    pub goals: GoalService<SqliteLedger>,
    pub pursuit: GoalPursuitService<SqliteLedger>,
    prompts: u32,
    cursor: u64,
}

pub struct Releasing(pub SqliteLedger, pub HostEpoch);

impl GoalContinuationAdmission for Releasing {
    fn admit(&mut self, wake: &GoalContinuationWake) -> Result<(), String> {
        self.0
            .release_agent_chat_prompt_after_readiness(&wake.message_id, &wake.run_id, self.1)
            .map_err(|error| error.to_string())
    }
}

pub struct Refusing;

impl GoalContinuationAdmission for Refusing {
    fn admit(&mut self, _: &GoalContinuationWake) -> Result<(), String> {
        Err("provider readiness was not proven".into())
    }
}

pub struct Unreleased;

impl GoalContinuationAdmission for Unreleased {
    fn admit(&mut self, _: &GoalContinuationWake) -> Result<(), String> {
        Ok(())
    }
}

fn create_conversation(ledger: &SqliteLedger, request_id: &str) -> AgentChatConversationId {
    let created =
        AgentChatConversationService::new(ledger.clone(), AgentChatConversationAuthority::Approved)
            .create(&AgentChatConversationRequest {
                account_id: None,
                temporary: false,
                request_id: AgentChatRequestId(request_id.into()),
                receipt_id: ReceiptId(request_id.into()),
                host_epoch: HostEpoch(1),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "haiku".into(),
                    effort: AgentChatEffort::Low,
                    mode: AgentChatMode::Agent,
                },
                workspace: WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            })
            .unwrap();
    let AgentChatConversationResult::Created(created) = created else {
        panic!("approved setup creates a conversation");
    };
    created.conversation_id
}

impl Harness {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
        Self {
            goals: GoalService::new(ledger.clone(), GoalAuthority::Approved),
            pursuit: GoalPursuitService::new(ledger.clone()),
            conversation: create_conversation(&ledger, "conversation"),
            directory,
            ledger,
            epoch: HostEpoch(1),
            prompts: 0,
            cursor: 10_000,
        }
    }

    pub fn restart(&mut self) {
        let previous = self.epoch;
        self.ledger.close_ingress(previous).unwrap();
        self.epoch = self.ledger.fence_and_open(previous).unwrap().epoch;
        self.ledger = SqliteLedger::open(self.directory.path().join("gent.db")).unwrap();
        self.goals = GoalService::new(self.ledger.clone(), GoalAuthority::Approved);
        self.pursuit = GoalPursuitService::new(self.ledger.clone());
    }

    pub fn set(&self, objective: &str, budget: Option<u64>, now: u64) -> GoalRecord {
        let GoalResult::Goal(Some(goal)) = self
            .goals
            .set(
                "set-request",
                &self.conversation,
                objective.into(),
                budget,
                self.epoch,
                now,
            )
            .unwrap()
        else {
            panic!("goal was not set");
        };
        goal
    }

    pub fn current(&self) -> GoalRecord {
        let GoalResult::Goal(Some(goal)) = self.goals.current(&self.conversation).unwrap() else {
            panic!("goal is missing");
        };
        goal
    }

    pub fn tick(&self, now: u64) -> GoalPursuitTick {
        self.pursuit
            .tick(
                self.epoch,
                now,
                &mut Releasing(self.ledger.clone(), self.epoch),
                |_| Ok(Some(())),
            )
            .unwrap()
    }

    pub fn user_prompt(&mut self, disposition: AgentChatPromptDisposition) -> AgentChatPromptSaved {
        self.prompt_in(self.conversation.clone(), disposition)
    }

    pub fn linked_child(&mut self, parent: &AgentChatPromptSaved) -> AgentChatPromptSaved {
        let child = create_conversation(&self.ledger, "child");
        self.ledger
            .record_conversation_link(
                &gent_types::ConversationLink {
                    parent_conversation_id: self.conversation.0.clone(),
                    child_conversation_id: child.0.clone(),
                    label: "Child".into(),
                    created_run_id: parent.run_id.0.clone(),
                    created_turn_id: parent.message.turn_id.clone(),
                    created_at_unix_seconds: 1,
                },
                &[],
                "link-child",
            )
            .unwrap();
        self.prompt_in(child, AgentChatPromptDisposition::Send)
    }

    pub fn other_chat(&mut self) -> AgentChatPromptSaved {
        let other = create_conversation(&self.ledger, "other");
        self.prompt_in(other, AgentChatPromptDisposition::Send)
    }

    pub fn message_sent(&mut self, from: &AgentChatPromptSaved, to: &AgentChatPromptSaved) {
        let fact = ConversationActivityFact::ConversationMessageSent {
            scope: self.scope(from),
            target_conversation_id: to.message.conversation_id.clone(),
            target_label: "Other".into(),
            delivery: gent_types::ConversationMessageDelivery::Queued,
            preview: "close it".into(),
        };
        self.publish(&fact);
    }

    pub fn provider_turn(&mut self, like: &AgentChatPromptSaved) {
        let turn = self
            .ledger
            .start_provider_turn(&self.conversation.0, &like.run_id.0, self.epoch)
            .unwrap();
        self.ledger
            .settle_provider_turn(&turn, self.epoch, DurableTurnPhase::Completed)
            .unwrap();
    }

    pub fn child(&mut self, saved: &AgentChatPromptSaved, id: &str, phase: Option<WorkPhase>) {
        let scope = self.scope(saved);
        self.publish(&match phase {
            None => ConversationActivityFact::SubagentStarted {
                scope,
                child_id: id.into(),
                parent_tool_use_id: format!("agent-{id}"),
            },
            Some(phase) => ConversationActivityFact::WorkPhase {
                scope,
                work_id: id.into(),
                kind: gent_types::ActivityWorkKind::Subagent,
                phase,
            },
        });
    }

    pub fn tool(&mut self, saved: &AgentChatPromptSaved, id: &str, phase: ToolPhase) {
        self.named_tool(saved, id, "Bash", phase);
    }

    pub fn named_tool(
        &mut self,
        saved: &AgentChatPromptSaved,
        id: &str,
        name: &str,
        phase: ToolPhase,
    ) {
        let fact = ConversationActivityFact::ToolActivity {
            scope: self.scope(saved),
            activity: ToolActivity {
                tool_use_id: id.into(),
                tool_name: name.into(),
                phase,
                input: None,
                output_digest: None,
                parent_tool_use_id: None,
            },
        };
        self.publish(&fact);
    }

    fn publish(&self, fact: &ConversationActivityFact) {
        self.ledger
            .append_conversation_orchestration_fact(fact, &format!("fact-{}", self.cursor))
            .unwrap();
    }

    fn scope(&mut self, saved: &AgentChatPromptSaved) -> ConversationActivityScope {
        self.cursor += 1;
        ConversationActivityScope {
            conversation_id: saved.message.conversation_id.clone(),
            run_id: saved.run_id.0.clone(),
            turn_id: saved.message.turn_id.clone(),
            host_epoch: self.epoch,
            cursor: self.cursor,
        }
    }

    pub fn ask_permission(&self, saved: &AgentChatPromptSaved) {
        self.ledger
            .save_pending_permission(&gent_types::PermissionDecisionRequest {
                binding: gent_types::PermissionDecisionBinding {
                    decision_id: gent_types::AgentChatDecisionId("decision".into()),
                    request_idempotency_key: "claude:decision".into(),
                    conversation_id: AgentChatConversationId(saved.message.conversation_id.clone()),
                    run_id: saved.run_id.clone(),
                    turn_id: saved.message.turn_id.clone(),
                    policy_id: "policy".into(),
                    policy_revision: 1,
                    host_epoch: self.epoch,
                    request_digest_sha256: gent_types::PermissionRequestDigest("a".repeat(64)),
                },
                request: gent_types::PermissionRequest {
                    tool_name: "Edit".into(),
                    category: gent_types::PermissionCategory::Edit,
                    input: None,
                    child_id: None,
                },
            })
            .unwrap();
    }

    fn prompt_in(
        &mut self,
        conversation_id: AgentChatConversationId,
        disposition: AgentChatPromptDisposition,
    ) -> AgentChatPromptSaved {
        self.prompts += 1;
        let saved = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("user-{}", self.prompts)),
                receipt_id: ReceiptId(format!("user-{}", self.prompts)),
                host_epoch: self.epoch,
                conversation_id,
                disposition,
                text: "user work".into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        self.ledger
            .release_agent_chat_prompt_after_readiness(
                &saved.message.message_id,
                &saved.run_id,
                self.epoch,
            )
            .unwrap();
        saved
    }

    pub fn switch(&self, provider: AgentChatProvider, model: &str) -> gent_types::AgentChatRunId {
        let parent_run_id = self
            .ledger
            .list_conversation_runs(&self.conversation.0)
            .unwrap()
            .last()
            .unwrap()
            .run_id
            .clone();
        let result = gent_runtime::AgentChatSelectionSwitchService::new(
            self.ledger.clone(),
            gent_runtime::AgentChatSelectionSwitchAuthority::Approved,
        )
        .switch(&gent_runtime::AgentChatSelectionSwitchRequest {
            account_id: None,
            request_id: AgentChatRequestId(format!("switch-{model}")),
            receipt_id: ReceiptId(format!("switch-{model}")),
            host_epoch: self.epoch,
            conversation_id: self.conversation.clone(),
            parent_run_id: gent_types::AgentChatRunId(parent_run_id),
            selection: AgentChatSelection {
                provider,
                model: model.into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Agent,
            },
            context_policy: gent_types::ContextPolicy::Preserve,
        })
        .unwrap();
        let gent_runtime::AgentChatSelectionSwitchResult::Switched(switched) = result else {
            panic!("approved switch creates a child run");
        };
        switched.run_id
    }

    pub fn start_next(&self) -> AgentChatPromptSaved {
        self.start_next_for(AgentChatProvider::Claude)
    }

    pub fn start_next_for(&self, provider: AgentChatProvider) -> AgentChatPromptSaved {
        let saved = self
            .ledger
            .claim_agent_chat_prompt_dispatch("provider-host", self.epoch, provider)
            .unwrap()
            .expect("a claimable prompt");
        let message = &saved.message.message_id;
        self.ledger
            .begin_agent_chat_prompt_launch(message, "provider-host", self.epoch)
            .unwrap();
        self.ledger
            .confirm_agent_chat_prompt_started(message, "provider-host", self.epoch)
            .unwrap();
        saved
    }

    pub fn work(&mut self, saved: &AgentChatPromptSaved, tokens: u64) {
        let scope = self.scope(saved);
        self.ledger
            .append_conversation_activity(&ConversationActivityFact::TokenUsage {
                scope,
                usage: gent_types::TokenUsage {
                    input_tokens: tokens,
                    ..gent_types::TokenUsage::default()
                },
            })
            .unwrap();
    }

    pub fn settle(&self, saved: &AgentChatPromptSaved, phase: DurableTurnPhase) {
        self.ledger
            .settle_agent_chat_prompt_terminal(
                &saved.message.message_id,
                "provider-host",
                self.epoch,
                phase,
            )
            .unwrap();
    }

    pub fn complete(&mut self, tokens: u64) -> AgentChatPromptSaved {
        let saved = self.start_next();
        self.work(&saved, tokens);
        self.settle(&saved, DurableTurnPhase::Completed);
        saved
    }
}
