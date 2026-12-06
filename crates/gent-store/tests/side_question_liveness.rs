use gent_ports::{
    AgentChatSideQuestionLedger, AgentChatWorkspaceLedger, Ledger,
    MAX_LIVE_SIDE_QUESTIONS_PER_CONVERSATION,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatProvider, AgentChatRequestId, AgentChatRunId, AgentChatSelection,
    AgentChatSideQuestion, AgentChatSideQuestionFailureCode, AgentChatSideQuestionStatus,
    HostEpoch, ReceiptId, WorkspaceRecord,
};

fn conversation() -> AgentChatConversationId {
    AgentChatConversationId("conversation-1".into())
}

fn ask(ledger: &SqliteLedger, name: &str, epoch: u64) -> Result<String, gent_ports::LedgerError> {
    ledger
        .ask_agent_chat_side_question(
            &AgentChatSideQuestion {
                request_id: AgentChatRequestId(format!("ask-{name}")),
                receipt_id: ReceiptId(format!("ask-receipt-{name}")),
                host_epoch: HostEpoch(epoch),
                conversation_id: conversation(),
                question: format!("question {name}"),
                created_at_unix_ms: 1,
            },
            &format!("side-{name}"),
        )
        .map(|asked| asked.record.side_question_id)
}

#[test]
fn side_questions_a_dead_gentd_left_pending_read_failed_and_free_their_slots() {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation(),
                run_id: AgentChatRunId("run-1".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    for index in 0..MAX_LIVE_SIDE_QUESTIONS_PER_CONVERSATION {
        ask(&ledger, &format!("old-{index}"), 1).unwrap();
    }
    assert!(ask(&ledger, "over", 1).is_err());
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    let abandoned = ledger
        .agent_chat_side_question("side-old-0")
        .unwrap()
        .unwrap();
    assert_eq!(abandoned.status, AgentChatSideQuestionStatus::Failed);
    assert_eq!(
        abandoned.failure_code,
        Some(AgentChatSideQuestionFailureCode::ProviderUnavailable)
    );
    assert!(
        ledger
            .list_agent_chat_side_questions(&conversation())
            .unwrap()
            .iter()
            .all(|record| record.status == AgentChatSideQuestionStatus::Failed)
    );
    for index in 0..MAX_LIVE_SIDE_QUESTIONS_PER_CONVERSATION {
        ask(&ledger, &format!("new-{index}"), 2).unwrap();
    }
    assert_eq!(
        ledger
            .agent_chat_side_question("side-new-0")
            .unwrap()
            .unwrap()
            .status,
        AgentChatSideQuestionStatus::Pending
    );
    assert!(ask(&ledger, "over-again", 2).is_err());
}
