use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger, Ledger,
    NormalizedSessionBatchLedger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, ConversationActivityFact,
    ConversationActivityScope, DurableTurnPhase, HostEpoch, NormalizedLifecycleSignal,
    NormalizedSessionBatch, NormalizedSessionLifecycle, ReceiptId, ToolActivity, ToolPhase,
    WorkspaceRecord,
};
use rusqlite::{StatementStatus, params};

use super::super::epoch::{FENCE, report_fenced_turns};
use super::super::run_live_status::WORK_FACTS;
use super::super::{liveness::latest_turn_phase, provider_turn::NEXT_SEQUENCE};
use super::{RECENT_ACTIVITY, live_turn_query};
use crate::SqliteLedger;

const TARGET: &str = "target";
const IDLE: &str = "old-0";

fn conversation(ledger: &SqliteLedger, name: &str) {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{name}")),
                idempotency_key: format!("create-key-{name}"),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(name.into()),
                run_id: AgentChatRunId(format!("run-{name}")),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "model".into(),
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
    lease(ledger, name, 1);
    ledger
        .save_run_session_binding(&gent_ports::RunSessionBinding {
            run_id: format!("run-{name}"),
            provider_session_id: format!("session-{name}"),
        })
        .unwrap();
}

fn lease(ledger: &SqliteLedger, name: &str, epoch: u64) {
    ledger
        .claim_run_lease(&gent_ports::RunLease {
            run_id: format!("run-{name}"),
            coordinator_id: "daemon".into(),
            host_epoch: HostEpoch(epoch),
        })
        .unwrap();
}

fn turn(ledger: &SqliteLedger, name: &str, request: &str, epoch: u64) -> AgentChatPromptSaved {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(request.into()),
            receipt_id: ReceiptId(format!("receipt-{request}")),
            host_epoch: HostEpoch(epoch),
            conversation_id: AgentChatConversationId(name.into()),
            disposition: AgentChatPromptDisposition::Send,
            text: "text".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    let message = &saved.message.message_id;
    ledger
        .release_agent_chat_prompt_after_readiness(message, &saved.run_id, HostEpoch(epoch))
        .unwrap();
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(epoch), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(message, "daemon", HostEpoch(epoch))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(message, "daemon", HostEpoch(epoch))
        .unwrap();
    for index in 0..4 {
        let id = format!("{request}-{index}");
        ledger
            .append_normalized_session_batch(&NormalizedSessionBatch {
                coordinator_id: "daemon".into(),
                conversation_id: name.into(),
                run_id: saved.run_id.0.clone(),
                turn_id: saved.message.turn_id.clone(),
                host_epoch: HostEpoch(epoch),
                lifecycle_event_id: format!("lifecycle-{id}"),
                lifecycle: NormalizedSessionLifecycle::Signal {
                    signal: NormalizedLifecycleSignal::AttentionCleared,
                },
                transcript: None,
                activity_event_id: Some(format!("activity-{id}")),
                activity: Some(ConversationActivityFact::ToolActivity {
                    scope: ConversationActivityScope {
                        conversation_id: name.into(),
                        run_id: saved.run_id.0.clone(),
                        turn_id: saved.message.turn_id.clone(),
                        host_epoch: HostEpoch(epoch),
                        cursor: 0,
                    },
                    activity: ToolActivity {
                        tool_use_id: id,
                        tool_name: "Bash".into(),
                        phase: ToolPhase::Started,
                        input: None,
                        output_digest: None,
                        parent_tool_use_id: None,
                    },
                }),
            })
            .unwrap();
    }
    saved
}

fn history(conversations: usize) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, TARGET);
    for index in 0..conversations {
        let name = format!("old-{index}");
        conversation(&ledger, &name);
        for (owner, request) in [
            (name.as_str(), format!("{name}-turn")),
            (TARGET, format!("target-{index}")),
        ] {
            let saved = turn(&ledger, owner, &request, 1);
            ledger
                .settle_agent_chat_prompt_terminal(
                    &saved.message.message_id,
                    "daemon",
                    HostEpoch(1),
                    DurableTurnPhase::Completed,
                )
                .unwrap();
        }
    }
    turn(&ledger, TARGET, "abandoned", 1);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    lease(&ledger, TARGET, 2);
    turn(&ledger, TARGET, "live", 2);
    ledger
}

fn steps(ledger: &SqliteLedger, query: &str, values: impl rusqlite::Params) -> i32 {
    let connection = ledger.lock().unwrap();
    let mut statement = connection.prepare(query).unwrap();
    let mut rows = statement.query(values).unwrap();
    while rows.next().unwrap().is_some() {}
    drop(rows);
    statement.get_status(StatementStatus::VmStep)
}

fn costs(ledger: &SqliteLedger) -> Vec<(&'static str, i32)> {
    let floor = super::liveness::floor(&ledger.lock().unwrap()).unwrap();
    let write = |query: &str, values: &[u64]| {
        let connection = ledger.lock().unwrap();
        connection.execute_batch("SAVEPOINT measure").unwrap();
        let mut statement = connection.prepare(query).unwrap();
        statement
            .execute(rusqlite::params_from_iter(values))
            .unwrap();
        let cost = statement.get_status(StatementStatus::VmStep);
        drop(statement);
        connection
            .execute_batch("ROLLBACK TO measure; RELEASE measure")
            .unwrap();
        cost
    };
    vec![
        ("fence", write(FENCE, &[3])),
        ("fencedTurns", write(&report_fenced_turns(), &[])),
        ("liveTurn", steps(ledger, &live_turn_query(), [TARGET])),
        ("noLiveTurn", steps(ledger, &live_turn_query(), [IDLE])),
        (
            "nextSequence",
            steps(ledger, NEXT_SEQUENCE, [IDLE, "run-old-0"]),
        ),
        (
            "linkedPhase",
            steps(ledger, &latest_turn_phase("?1"), [IDLE]),
        ),
        (
            "recentActivity",
            steps(
                ledger,
                RECENT_ACTIVITY,
                params![TARGET, "run-target", floor],
            ),
        ),
        (
            "workAfterFloor",
            steps(ledger, WORK_FACTS, params!["run-target", floor]),
        ),
    ]
}

#[test]
fn startup_and_live_state_reads_cost_the_same_however_long_the_history_is() {
    let short = history(3);
    let long = history(30);
    assert!(short.live_turn(TARGET).unwrap().is_some());
    assert_eq!(
        long.live_turn(TARGET).unwrap().map(|turn| turn.turn_id),
        short.live_turn(TARGET).unwrap().map(|turn| turn.turn_id)
    );
    assert_eq!(costs(&long), costs(&short));
}
