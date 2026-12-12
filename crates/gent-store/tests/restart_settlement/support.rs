use gent_ports::{
    AgentChatPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger,
    ConversationActivityLedger, Ledger, NormalizedSessionBatchLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    ActivityWorkKind, AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort,
    AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, ConversationActivityFact,
    ConversationActivityScope, EndedItem, HostEpoch, LiveWorkKind, NormalizedLifecycleSignal,
    NormalizedSessionBatch, NormalizedSessionLifecycle, ReceiptId, ToolActivity, ToolPhase,
    WorkPhase, WorkspaceRecord,
};

pub(super) const OLD: i64 = 1_700_000_000_000;

pub(super) fn conversation(ledger: &SqliteLedger, name: &str, epoch: u64) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{name}")),
                idempotency_key: format!("create-key-{name}"),
                host_epoch: HostEpoch(epoch),
                conversation_id: AgentChatConversationId(format!("conversation-{name}")),
                run_id: AgentChatRunId(format!("run-{name}")),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    lease(ledger, name, epoch);
    ledger
        .save_run_session_binding(&gent_ports::RunSessionBinding {
            run_id: format!("run-{name}"),
            provider_session_id: format!("session-{name}"),
        })
        .unwrap();
}

pub(super) fn lease(ledger: &SqliteLedger, name: &str, epoch: u64) {
    ledger
        .claim_run_lease(&gent_ports::RunLease {
            run_id: format!("run-{name}"),
            coordinator_id: "daemon".into(),
            host_epoch: HostEpoch(epoch),
        })
        .unwrap();
}

pub(super) fn prompt_turn(ledger: &SqliteLedger, name: &str) -> String {
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("prompt-{name}")),
            receipt_id: ReceiptId(format!("prompt-receipt-{name}")),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId(format!("conversation-{name}")),
            disposition: AgentChatPromptDisposition::Send,
            text: "hello".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap()
        .message
        .turn_id
}

pub(super) fn scope(name: &str, turn: &str, epoch: u64) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: format!("conversation-{name}"),
        run_id: format!("run-{name}"),
        turn_id: turn.into(),
        host_epoch: HostEpoch(epoch),
        cursor: 0,
    }
}

pub(super) fn tool(
    name: &str,
    turn: &str,
    epoch: u64,
    id: &str,
    phase: ToolPhase,
) -> ConversationActivityFact {
    ConversationActivityFact::ToolActivity {
        scope: scope(name, turn, epoch),
        activity: ToolActivity {
            tool_use_id: id.into(),
            tool_name: "Bash".into(),
            phase,
            input: None,
            output_digest: None,
            parent_tool_use_id: None,
        },
    }
}

pub(super) fn child_tool(
    name: &str,
    turn: &str,
    id: &str,
    parent: &str,
) -> ConversationActivityFact {
    ConversationActivityFact::ToolActivity {
        scope: scope(name, turn, 1),
        activity: ToolActivity {
            tool_use_id: id.into(),
            tool_name: "Bash".into(),
            phase: ToolPhase::Started,
            input: None,
            output_digest: None,
            parent_tool_use_id: Some(parent.into()),
        },
    }
}

pub(super) fn child(name: &str, turn: &str, id: &str) -> ConversationActivityFact {
    ConversationActivityFact::SubagentStarted {
        scope: scope(name, turn, 1),
        child_id: id.into(),
        parent_tool_use_id: format!("agent-{id}"),
    }
}

pub(super) fn child_done(name: &str, turn: &str, id: &str) -> ConversationActivityFact {
    ConversationActivityFact::WorkPhase {
        scope: scope(name, turn, 1),
        work_id: id.into(),
        kind: ActivityWorkKind::Subagent,
        phase: WorkPhase::Done,
    }
}

pub(super) fn record(
    ledger: &SqliteLedger,
    name: &str,
    turn: &str,
    epoch: u64,
    facts: Vec<ConversationActivityFact>,
) {
    for (index, fact) in facts.into_iter().enumerate() {
        let id = format!("{name}-{turn}-{epoch}-{index}");
        ledger
            .append_normalized_session_batch(&NormalizedSessionBatch {
                coordinator_id: "daemon".into(),
                conversation_id: format!("conversation-{name}"),
                run_id: format!("run-{name}"),
                turn_id: turn.into(),
                host_epoch: HostEpoch(epoch),
                lifecycle_event_id: format!("lifecycle-{id}"),
                lifecycle: NormalizedSessionLifecycle::Signal {
                    signal: NormalizedLifecycleSignal::AttentionCleared,
                },
                transcript: None,
                activity_event_id: Some(format!("activity-{id}")),
                activity: Some(fact),
            })
            .unwrap();
    }
}

pub(super) fn latest(ledger: &SqliteLedger, name: &str) -> Vec<(String, String)> {
    let mut phases: Vec<(String, String)> = Vec::new();
    for fact in ledger
        .read_conversation_activity_page(
            &format!("conversation-{name}"),
            &format!("run-{name}"),
            0,
            gent_ports::MAX_CONVERSATION_ACTIVITY_PAGE_FACTS,
        )
        .unwrap()
        .facts
    {
        let (id, phase) = match fact {
            ConversationActivityFact::ToolActivity { activity, .. } => {
                (activity.tool_use_id, format!("{:?}", activity.phase))
            }
            ConversationActivityFact::SubagentStarted { child_id, .. } => {
                (child_id, "Started".into())
            }
            ConversationActivityFact::WorkPhase { work_id, phase, .. } => {
                (work_id, format!("{phase:?}"))
            }
            _ => continue,
        };
        phases.retain(|(seen, _)| *seen != id);
        phases.push((id, phase));
    }
    phases.sort();
    phases
}

pub(super) fn ended(ledger: &SqliteLedger, name: &str) -> Vec<(String, String)> {
    let mut ended: Vec<(String, String)> = liveness(ledger, name)
        .ended
        .into_iter()
        .filter_map(|item| match item {
            EndedItem::Turn {
                turn_id,
                phase,
                end_cursor: None,
                ..
            } => Some((turn_id, format!("{phase:?}"))),
            EndedItem::Tool {
                tool_use_id,
                phase,
                notice,
                end_cursor: None,
                ..
            } => Some((
                tool_use_id,
                format!("{phase:?}{}", if notice.is_some() { "+notice" } else { "" }),
            )),
            EndedItem::Child {
                child_id,
                phase,
                end_cursor: None,
                ..
            } => Some((child_id, format!("{phase:?}"))),
            EndedItem::Command {
                command_id,
                phase,
                end_cursor: None,
                ..
            } => Some((command_id, format!("{phase:?}"))),
            _ => None,
        })
        .collect();
    ended.sort();
    ended
}

pub(super) fn live(ledger: &SqliteLedger, name: &str) -> Vec<(LiveWorkKind, String)> {
    liveness(ledger, name)
        .live_work
        .into_iter()
        .map(|work| (work.kind, work.work_id))
        .collect()
}

pub(super) fn liveness(ledger: &SqliteLedger, name: &str) -> gent_types::ProjectionLiveness {
    ledger
        .projection_liveness(
            &format!("conversation-{name}"),
            1,
            i64::MAX.unsigned_abs(),
            &[],
        )
        .unwrap()
}

pub(super) fn written(path: &std::path::Path) -> (i64, i64, i64) {
    let connection = rusqlite::Connection::open(path).unwrap();
    let count = |table: &str| -> i64 {
        connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    (
        count("events"),
        count("conversation_activity_facts"),
        count("agent_chat_projection_events"),
    )
}

pub(super) fn recency(ledger: &SqliteLedger, name: &str) -> u64 {
    ledger
        .read_agent_chat_summary(&format!("conversation-{name}"))
        .unwrap()
        .updated_at_unix_ms
}
