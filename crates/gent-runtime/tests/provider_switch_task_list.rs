use gent_drivers::PublicProvider;
use gent_drivers::conversation_context_input::{
    fresh_input_limit, render_fresh_conversation_input,
};
use gent_drivers::public_protocol::{PublicWireFact, normalize_public_frame};
use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatSelectionLedger,
    AgentChatWorkspaceLedger, Ledger, NormalizedSessionBatchLedger, RunLease, RunSessionBinding,
    TranscriptLedger,
};
use gent_runtime::{AgentChatRunContextService, ConversationContextArtifactService};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, AgentChatSelectionSwitch,
    ContextPolicy, ConversationActivityFact, ConversationActivityScope, DurableTurnPhase,
    HostEpoch, NormalizedLifecycleSignal, NormalizedProviderEvent, NormalizedSessionBatch,
    NormalizedSessionLifecycle, NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId,
    WorkspaceRecord,
};
use serde_json::{Value, json};

const EPOCH: HostEpoch = HostEpoch(1);
const DAEMON: &str = "daemon-a";

fn selection(provider: AgentChatProvider, model: &str) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: model.into(),
        effort: AgentChatEffort::Low,
        mode: AgentChatMode::Ask,
    }
}

struct Chat {
    ledger: SqliteLedger,
    conversation: AgentChatConversationId,
    running: AgentChatPromptSaved,
    provider: AgentChatProvider,
    facts: u32,
}

impl Chat {
    fn new(provider: AgentChatProvider, model: &str) -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        let conversation = AgentChatConversationId("conversation".into());
        ledger
            .create_agent_chat_conversation_in_workspace(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId("create".into()),
                    idempotency_key: "create".into(),
                    host_epoch: EPOCH,
                    conversation_id: conversation.clone(),
                    run_id: AgentChatRunId("run-1".into()),
                    selection: selection(provider, model),
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            )
            .unwrap();
        let running = save(&ledger, &conversation, "first question");
        let claimed = ledger
            .claim_agent_chat_prompt_dispatch(DAEMON, EPOCH, provider)
            .unwrap()
            .unwrap();
        ledger
            .begin_agent_chat_prompt_launch(&claimed.message.message_id, DAEMON, EPOCH)
            .unwrap();
        ledger
            .confirm_agent_chat_prompt_started(&claimed.message.message_id, DAEMON, EPOCH)
            .unwrap();
        ledger
            .claim_run_lease(&RunLease {
                run_id: "run-1".into(),
                coordinator_id: DAEMON.into(),
                host_epoch: EPOCH,
            })
            .unwrap();
        ledger
            .save_run_session_binding(&RunSessionBinding {
                run_id: "run-1".into(),
                provider_session_id: "private-session".into(),
            })
            .unwrap();
        Self {
            ledger,
            conversation,
            running,
            provider,
            facts: 0,
        }
    }

    fn frame(&mut self, frame: &Value) {
        let provider = match self.provider {
            AgentChatProvider::Codex => PublicProvider::Codex,
            _ => PublicProvider::Claude,
        };
        for fact in normalize_public_frame(provider, frame) {
            let scope = ConversationActivityScope {
                conversation_id: self.conversation.0.clone(),
                run_id: self.running.run_id.0.clone(),
                turn_id: self.running.message.turn_id.clone(),
                host_epoch: EPOCH,
                cursor: 0,
            };
            let (lifecycle, activity) = match fact {
                PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity { activity }) => {
                    (
                        NormalizedSessionLifecycle::Signal {
                            signal: NormalizedLifecycleSignal::ToolActivity {
                                activity: activity.clone(),
                            },
                        },
                        ConversationActivityFact::ToolActivity { scope, activity },
                    )
                }
                PublicWireFact::Event(NormalizedProviderEvent::ToolOutputDelta {
                    tool_use_id,
                    text,
                    is_partial,
                }) => (
                    NormalizedSessionLifecycle::Event {
                        event: NormalizedProviderEvent::ToolOutputDelta {
                            tool_use_id: tool_use_id.clone(),
                            text: text.clone(),
                            is_partial,
                        },
                    },
                    ConversationActivityFact::ToolOutput {
                        scope,
                        tool_use_id,
                        text,
                        is_partial,
                        source_lifecycle_event_id: None,
                    },
                ),
                _ => continue,
            };
            self.facts += 1;
            self.ledger
                .append_normalized_session_batch(&NormalizedSessionBatch {
                    coordinator_id: DAEMON.into(),
                    conversation_id: self.conversation.0.clone(),
                    run_id: self.running.run_id.0.clone(),
                    turn_id: self.running.message.turn_id.clone(),
                    host_epoch: EPOCH,
                    lifecycle_event_id: format!("lifecycle-{}", self.facts),
                    lifecycle,
                    transcript: None,
                    activity_event_id: Some(format!("activity-{}", self.facts)),
                    activity: Some(activity),
                })
                .unwrap();
        }
    }

    fn plan(&mut self, steps: &[(&str, &str)]) {
        let plan = steps
            .iter()
            .map(|(step, status)| json!({"step": step, "status": status}))
            .collect::<Vec<_>>();
        self.frame(&json!({"method":"turn/plan/updated","params":{"threadId":"thread","turnId":"native-turn","plan":plan}}));
    }

    fn claude_tool(&mut self, id: &str, name: &str, input: &Value, output: &str) {
        self.frame(&json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]},"parent_tool_use_id":null,"session_id":"s"}));
        self.frame(&json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"tool_name":name,"content":output}]},"parent_tool_use_id":null,"session_id":"s"}));
    }

    fn proposed_plan(&self, text: &str) {
        self.ledger
            .append_normalized_transcript(
                &self.conversation,
                &NormalizedTranscriptAppend {
                    event_id: "plan".into(),
                    turn_id: self.running.message.turn_id.clone(),
                    run_id: self.running.run_id.0.clone(),
                    kind: NormalizedTranscriptKind::Plan,
                    text: text.into(),
                    is_partial: false,
                },
            )
            .unwrap();
    }

    fn switched_prompt(
        &self,
        provider: AgentChatProvider,
        model: &str,
        policy: ContextPolicy,
    ) -> String {
        self.ledger
            .settle_agent_chat_prompt_terminal(
                &self.running.message.message_id,
                DAEMON,
                EPOCH,
                DurableTurnPhase::Completed,
            )
            .unwrap();
        let child = AgentChatRunId("run-2".into());
        self.ledger
            .switch_agent_chat_selection(&AgentChatSelectionSwitch {
                account_id: None,
                receipt_id: ReceiptId("switch".into()),
                idempotency_key: "switch".into(),
                host_epoch: EPOCH,
                conversation_id: self.conversation.clone(),
                parent_run_id: AgentChatRunId("run-1".into()),
                run_id: child.clone(),
                selection: selection(provider, model),
                context_policy: policy,
            })
            .unwrap();
        let follow_up = save(&self.ledger, &self.conversation, "follow-up");
        let run = AgentChatRunContextService::new(self.ledger.clone())
            .resolve(&self.conversation, &child)
            .unwrap();
        let context = ConversationContextArtifactService::new(self.ledger.clone())
            .project_run_before_message(&run, &follow_up.message.message_id)
            .unwrap();
        render_fresh_conversation_input(&context, "follow-up", fresh_input_limit("follow-up"))
            .unwrap()
            .prompt()
            .to_owned()
    }
}

fn save(
    ledger: &SqliteLedger,
    conversation: &AgentChatConversationId,
    text: &str,
) -> AgentChatPromptSaved {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(text.into()),
            receipt_id: ReceiptId(format!("receipt-{text}")),
            host_epoch: EPOCH,
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: text.into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(&saved.message.message_id, &saved.run_id, EPOCH)
        .unwrap();
    saved
}

#[test]
fn a_codex_checklist_reaches_the_claude_run_that_follows_it() {
    let mut chat = Chat::new(AgentChatProvider::Codex, "gpt-5.6-luna");
    chat.plan(&[("Inspect", "inProgress"), ("Implement", "pending")]);
    chat.plan(&[
        ("Inspect", "completed"),
        ("Implement", "inProgress"),
        ("Verify", "pending"),
    ]);
    let prompt = chat.switched_prompt(AgentChatProvider::Claude, "haiku", ContextPolicy::Preserve);
    assert!(
        prompt.contains("- [completed] Inspect\n- [in progress] Implement\n- [pending] Verify"),
        "{prompt}"
    );
    assert_eq!(prompt.matches("Implement").count(), 1, "{prompt}");
}

#[test]
fn claude_tasks_reach_the_codex_run_that_follows_them() {
    let mut chat = Chat::new(AgentChatProvider::Claude, "haiku");
    for (number, subject) in [(1, "Fix the parser"), (2, "Fix the lexer"), (3, "Dropped")] {
        chat.claude_tool(
            &format!("create-{number}"),
            "TaskCreate",
            &json!({"subject": subject, "description": "Do it"}),
            &format!("Task #{number} created successfully: {subject}"),
        );
    }
    for (id, number, status) in [("u-1", "1", "completed"), ("u-3", "3", "deleted")] {
        chat.claude_tool(
            id,
            "TaskUpdate",
            &json!({"taskId": number, "status": status}),
            &format!("Updated task #{number} status"),
        );
    }
    let prompt = chat.switched_prompt(
        AgentChatProvider::Codex,
        "gpt-5.6-luna",
        ContextPolicy::Preserve,
    );
    assert!(
        prompt.contains("- [completed] Fix the parser\n- [pending] Fix the lexer\n"),
        "{prompt}"
    );
    assert!(!prompt.contains("Dropped"), "{prompt}");
}

#[test]
fn a_checklist_is_carried_until_it_is_finished() {
    let carried = |last_status| {
        let mut chat = Chat::new(AgentChatProvider::Codex, "gpt-5.6-luna");
        chat.plan(&[("Inspect", "completed"), ("Implement", last_status)]);
        chat.switched_prompt(AgentChatProvider::Claude, "haiku", ContextPolicy::Preserve)
    };
    let open = carried("inProgress");
    assert!(open.contains("- [in progress] Implement"), "{open}");
    let finished = carried("completed");
    assert!(!finished.contains("Implement"), "{finished}");
}

#[test]
fn a_checklist_is_carried_unless_the_conversation_is_cleared() {
    let carried = |policy| {
        let mut chat = Chat::new(AgentChatProvider::Codex, "gpt-5.6-luna");
        chat.plan(&[("Inspect", "inProgress")]);
        chat.switched_prompt(AgentChatProvider::Claude, "haiku", policy)
    };
    let preserved = carried(ContextPolicy::Preserve);
    assert!(preserved.contains("- [in progress] Inspect"), "{preserved}");
    assert_eq!(carried(ContextPolicy::Clear), "follow-up");
}

#[test]
fn a_proposed_plan_is_carried_beside_the_checklist() {
    let mut chat = Chat::new(AgentChatProvider::Codex, "gpt-5.6-luna");
    chat.proposed_plan("Rewrite the module in two steps");
    chat.plan(&[("Inspect", "inProgress")]);
    let prompt = chat.switched_prompt(AgentChatProvider::Claude, "haiku", ContextPolicy::Preserve);
    assert!(
        prompt.contains("]\nRewrite the module in two steps\n"),
        "{prompt}"
    );
    assert!(prompt.contains("- [in progress] Inspect\n"), "{prompt}");
}
