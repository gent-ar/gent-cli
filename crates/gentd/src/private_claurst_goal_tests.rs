use gent_ports::{
    AgentChatLedger, ClaurstSessionBinding, ClaurstSourceId, ClaurstStartRequest,
    ClaurstSubmitRequest, GoalLedger, Ledger, RunLease,
};
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_testkit::FakePrivateClaurstBridge;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatProvider, AgentChatRunId, AgentChatSelection, CapabilitySet,
    FrozenConversationContext, GOAL_SCHEMA_VERSION, GoalBinding, GoalRecord, GoalStatus, HostEpoch,
    ReceiptId,
};

use crate::private_claurst_ingress::PrivateClaurstIngress;

#[tokio::test]
async fn goal_c8_an_active_goal_never_rewrites_the_prompts_claurst_receives() {
    let ledger = ledger();
    ledger
        .create_goal(None, None, &goal(), HostEpoch(1))
        .unwrap();
    let bridge = FakePrivateClaurstBridge::default();
    bridge.push_start_binding(binding());
    let mut ingress = PrivateClaurstIngress::new(
        Coordinator::new(ledger.clone(), CapabilitySet::default()),
        ledger,
        bridge.clone(),
        "daemon-a".into(),
    );
    let binding = ingress.start(start(), HostEpoch(1)).await.unwrap();
    ingress.submit(submit(binding)).await.unwrap();
    assert_eq!(bridge.starts()[0].prompt, "start");
    assert_eq!(bridge.submissions()[0].prompt, "continue");
}

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation(&AgentChatConversationCreate {
            receipt_id: ReceiptId("conversation-receipt".into()),
            idempotency_key: "conversation-key".into(),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-a".into()),
            run_id: AgentChatRunId("run-a".into()),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claurst,
                model: "private".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            },
        })
        .unwrap();
    ledger
        .claim_run_lease(&RunLease {
            run_id: "run-a".into(),
            coordinator_id: "daemon-a".into(),
            host_epoch: HostEpoch(1),
        })
        .unwrap();
    ledger
}

fn goal() -> GoalRecord {
    GoalRecord {
        schema_version: GOAL_SCHEMA_VERSION,
        binding: GoalBinding {
            goal_id: "goal-1".into(),
            conversation_id: AgentChatConversationId("conversation-a".into()),
        },
        revision: 1,
        status: GoalStatus::Active,
        reason: gent_types::GoalStatusReason::UserSet,
        objective: "Complete safely".into(),
        note: None,
        time_used_seconds: 0,
        active_since: Some(1),
        tokens_used: 0,
        token_budget: None,
        turns_without_progress: 0,
        accounted_through_ordinal: 0,
        created_at: 1,
        updated_at: 1,
    }
}

fn start() -> ClaurstStartRequest {
    ClaurstStartRequest {
        run_id: "run-a".into(),
        source_id: ClaurstSourceId("source-a".into()),
        turn_id: "turn-a".into(),
        prompt: "start".into(),
        context: FrozenConversationContext::cleared(AgentChatConversationId(
            "conversation-a".into(),
        )),
        attachments: vec![],
    }
}

fn binding() -> ClaurstSessionBinding {
    ClaurstSessionBinding {
        run_id: "run-a".into(),
        source_id: ClaurstSourceId("source-a".into()),
        opaque_session_id: "private-session".into(),
    }
}

fn submit(binding: ClaurstSessionBinding) -> ClaurstSubmitRequest {
    ClaurstSubmitRequest {
        binding,
        turn_id: "turn-b".into(),
        prompt: "continue".into(),
        attachments: vec![],
    }
}
