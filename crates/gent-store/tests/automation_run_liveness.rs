use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger,
    AutomationLedger, Ledger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, AutomationAction, AutomationDefinition,
    AutomationId, AutomationNotifications, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationTrigger, DurableTurnPhase, HostEpoch, ReceiptId, WorkspaceRecord,
};

fn selection() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "gpt-5.6".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

fn running(ledger: &SqliteLedger) -> AgentChatPromptSaved {
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("conversation-1".into()),
                run_id: AgentChatRunId("run-1".into()),
                selection: selection(),
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    ledger
        .create_automation(&AutomationDefinition {
            automation_id: AutomationId("automation-1".into()),
            workspace_id: "workspace-1".into(),
            name: "Check".into(),
            working_directory: "/workspace".into(),
            enabled: true,
            action: AutomationAction::Prompt {
                prompt: "Check".into(),
            },
            trigger: AutomationTrigger::Manual,
            condition: None,
            selection: selection(),
            chain_target: None,
            notifications: AutomationNotifications {
                on_success: true,
                on_error: true,
            },
            created_at: 1,
            updated_at: 1,
            last_run: None,
        })
        .unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("prompt".into()),
            receipt_id: ReceiptId("prompt-receipt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("conversation-1".into()),
            disposition: AgentChatPromptDisposition::Send,
            text: "Check".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(
            &saved.message.message_id,
            &saved.run_id,
            HostEpoch(1),
        )
        .unwrap();
    ledger
        .record_automation_run(&AutomationRun {
            run_id: AutomationRunId("automation-run-1".into()),
            automation_id: AutomationId("automation-1".into()),
            conversation_id: Some("conversation-1".into()),
            parent_run_id: None,
            started_at: 2,
            ended_at: None,
            status: AutomationRunStatus::Running,
            summary: None,
            error: None,
            condition_result: None,
        })
        .unwrap();
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(&saved.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(&saved.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    saved
}

fn status(ledger: &SqliteLedger) -> AutomationRunStatus {
    let run = ledger
        .find_automation_run(&AutomationRunId("automation-run-1".into()))
        .unwrap()
        .unwrap();
    let listed = ledger
        .list_automation_runs(&AutomationId("automation-1".into()), 1)
        .unwrap();
    assert_eq!(listed, std::slice::from_ref(&run));
    run.status
}

#[test]
fn an_automation_run_follows_its_turn_to_completion() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let saved = running(&ledger);
    assert_eq!(status(&ledger), AutomationRunStatus::Running);
    ledger
        .settle_agent_chat_prompt_terminal(
            &saved.message.message_id,
            "daemon",
            HostEpoch(1),
            DurableTurnPhase::Completed,
        )
        .unwrap();
    assert_eq!(status(&ledger), AutomationRunStatus::Success);
}

#[test]
fn an_automation_run_whose_gentd_died_never_reads_running_again() {
    let ledger = SqliteLedger::in_memory().unwrap();
    running(&ledger);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    assert_eq!(status(&ledger), AutomationRunStatus::Cancelled);
}
