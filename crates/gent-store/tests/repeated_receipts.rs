use gent_ports::{
    AgentChatForkLedger, AgentChatPromptLedger, AgentChatSelectionLedger,
    AgentChatSideQuestionLedger, AgentChatWorkspaceLedger, ConversationLedger, Ledger, LedgerError,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationCreated, AgentChatConversationId,
    AgentChatEffort, AgentChatFork, AgentChatMode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelection, AgentChatSelectionSwitch, AgentChatSideQuestion,
    AgentChatSideQuestionCancel, AgentChatSideQuestionStatus, ContextPolicy, HostEpoch, ReceiptId,
    WorkspaceRecord,
};

const FIRST: HostEpoch = HostEpoch(1);

struct Host {
    directory: tempfile::TempDir,
    ledger: SqliteLedger,
}

impl Host {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
        create(&ledger, FIRST, selection(AgentChatEffort::Low)).unwrap();
        Self { directory, ledger }
    }

    fn restarted(self) -> (Self, HostEpoch) {
        self.ledger.close_ingress(FIRST).unwrap();
        drop(self.ledger);
        let ledger = SqliteLedger::open(self.directory.path().join("gent.db")).unwrap();
        let epoch = ledger.fence_and_open(FIRST).unwrap().epoch;
        let directory = self.directory;
        (Self { directory, ledger }, epoch)
    }

    fn runs(&self) -> usize {
        self.ledger
            .list_conversation_runs("conversation-1")
            .unwrap()
            .len()
    }
}

fn selection(effort: AgentChatEffort) -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "gpt-5.6".into(),
        effort,
        mode: AgentChatMode::Agent,
    }
}

fn conversation() -> AgentChatConversationId {
    AgentChatConversationId("conversation-1".into())
}

fn create(
    ledger: &SqliteLedger,
    host_epoch: HostEpoch,
    selection: AgentChatSelection,
) -> Result<AgentChatConversationCreated, LedgerError> {
    ledger.create_agent_chat_conversation_in_workspace(
        &AgentChatConversationCreate {
            receipt_id: ReceiptId("create-receipt".into()),
            idempotency_key: "create-key".into(),
            host_epoch,
            conversation_id: conversation(),
            run_id: AgentChatRunId("run-1".into()),
            selection,
        },
        &WorkspaceRecord {
            workspace_id: "workspace-1".into(),
            canonical_path: "/workspace".into(),
        },
    )
}

#[test]
fn a_repeated_create_returns_the_conversation_it_made() {
    let host = Host::new();
    let made = create(&host.ledger, FIRST, selection(AgentChatEffort::Low)).unwrap();
    let (host, epoch) = host.restarted();
    assert_eq!(
        create(&host.ledger, epoch, selection(AgentChatEffort::Low)).unwrap(),
        made
    );
    assert!(create(&host.ledger, epoch, selection(AgentChatEffort::High)).is_err());
    assert_eq!(host.ledger.list_conversations().unwrap().len(), 1);
}

#[test]
fn a_repeated_fork_returns_the_conversation_it_made() {
    let host = Host::new();
    let [first, second] = ["one", "two"].map(|text| {
        host.ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(text.into()),
                receipt_id: ReceiptId(text.into()),
                host_epoch: FIRST,
                conversation_id: conversation(),
                disposition: AgentChatPromptDisposition::Send,
                text: text.into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap()
            .message
            .message_id
    });
    let fork = |ledger: &SqliteLedger, host_epoch, message: &str| {
        ledger.fork_agent_chat_conversation(
            &AgentChatFork {
                request_id: AgentChatRequestId("fork".into()),
                receipt_id: ReceiptId("fork-receipt".into()),
                host_epoch,
                source_conversation_id: conversation(),
                fork_through_message_id: message.into(),
            },
            &AgentChatConversationId("conversation-2".into()),
            &AgentChatRunId("run-2".into()),
        )
    };
    let made = fork(&host.ledger, FIRST, &first).unwrap();
    let (host, epoch) = host.restarted();
    assert_eq!(fork(&host.ledger, epoch, &first).unwrap(), made);
    assert!(fork(&host.ledger, epoch, &second).is_err());
    assert_eq!(host.ledger.list_conversations().unwrap().len(), 2);
}

fn switch(
    host_epoch: HostEpoch,
    effort: AgentChatEffort,
    context_policy: ContextPolicy,
) -> AgentChatSelectionSwitch {
    AgentChatSelectionSwitch {
        receipt_id: ReceiptId("switch-receipt".into()),
        idempotency_key: "switch-key".into(),
        host_epoch,
        conversation_id: conversation(),
        parent_run_id: AgentChatRunId("run-1".into()),
        run_id: AgentChatRunId("run-2".into()),
        selection: selection(effort),
        context_policy,
        account_id: None,
    }
}

#[test]
fn a_repeated_switch_returns_its_result_in_place_and_in_a_new_run() {
    for (policy, runs) in [(ContextPolicy::Preserve, 1), (ContextPolicy::Clear, 2)] {
        let host = Host::new();
        let made = host
            .ledger
            .switch_agent_chat_selection(&switch(FIRST, AgentChatEffort::High, policy))
            .unwrap();
        let (host, epoch) = host.restarted();
        let repeated = host
            .ledger
            .switch_agent_chat_selection(&switch(epoch, AgentChatEffort::High, policy))
            .unwrap();
        assert_eq!(repeated, made);
        assert!(
            host.ledger
                .switch_agent_chat_selection(&switch(epoch, AgentChatEffort::Medium, policy))
                .is_err()
        );
        assert_eq!(host.runs(), runs);
    }
}

#[test]
fn a_repeated_side_question_dismissal_returns_the_dismissed_question() {
    let host = Host::new();
    for name in ["one", "two"] {
        host.ledger
            .ask_agent_chat_side_question(
                &AgentChatSideQuestion {
                    request_id: AgentChatRequestId(name.into()),
                    receipt_id: ReceiptId(name.into()),
                    host_epoch: FIRST,
                    conversation_id: conversation(),
                    question: name.into(),
                    created_at_unix_ms: 1,
                },
                name,
            )
            .unwrap();
    }
    let cancel = |ledger: &SqliteLedger, host_epoch, name: &str| {
        ledger.cancel_agent_chat_side_question(&AgentChatSideQuestionCancel {
            request_id: AgentChatRequestId("cancel".into()),
            receipt_id: ReceiptId("cancel-receipt".into()),
            host_epoch,
            side_question_id: name.into(),
        })
    };
    let made = cancel(&host.ledger, FIRST, "one").unwrap();
    assert_eq!(made.record.status, AgentChatSideQuestionStatus::Cancelled);
    let (host, epoch) = host.restarted();
    assert_eq!(cancel(&host.ledger, epoch, "one").unwrap(), made);
    assert!(cancel(&host.ledger, epoch, "two").is_err());
}
