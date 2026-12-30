use gent_ports::{AgentChatReadLedger, AgentChatSelectionLedger, AgentChatWorkspaceLedger};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatConversationWorktree,
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRunId, AgentChatSelection,
    AgentChatSelectionSwitch, ContextPolicy, HostEpoch, ReceiptId, WorkspaceRecord,
};
use rusqlite::Connection;

fn selection(provider: AgentChatProvider) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: "haiku".into(),
        effort: AgentChatEffort::Low,
        mode: AgentChatMode::Ask,
    }
}

fn command(key: &str) -> AgentChatConversationCreate {
    AgentChatConversationCreate {
        receipt_id: ReceiptId(format!("receipt-{key}")),
        idempotency_key: format!("key-{key}"),
        host_epoch: HostEpoch(1),
        conversation_id: AgentChatConversationId(format!("conversation-{key}")),
        run_id: AgentChatRunId(format!("run-{key}")),
        selection: selection(AgentChatProvider::Claude),
    }
}

fn workspace() -> WorkspaceRecord {
    WorkspaceRecord {
        workspace_id: "workspace-parent".into(),
        canonical_path: "/projects/my repo".into(),
    }
}

fn worktree() -> AgentChatConversationWorktree {
    AgentChatConversationWorktree {
        path: "/projects/.gent-worktrees/my repo/feature-caf\u{e9}".into(),
        branch: "feature/caf\u{e9}".into(),
    }
}

fn switch(ledger: &SqliteLedger, key: &str, parent: &str, run: &str, policy: ContextPolicy) {
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId(format!("switch-{run}")),
            idempotency_key: format!("switch-{run}"),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId(format!("conversation-{key}")),
            parent_run_id: AgentChatRunId(parent.into()),
            run_id: AgentChatRunId(run.into()),
            selection: selection(AgentChatProvider::Codex),
            context_policy: policy,
        })
        .unwrap();
}

#[test]
fn every_run_of_a_worktree_conversation_executes_in_the_worktree() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let create = command("tree");
    ledger
        .create_agent_chat_conversation_placed(
            &create,
            &workspace(),
            Some(&worktree()),
            None,
            false,
        )
        .unwrap();
    switch(
        &ledger,
        "tree",
        "run-tree",
        "run-switched",
        ContextPolicy::Preserve,
    );
    switch(
        &ledger,
        "tree",
        "run-switched",
        "run-cleared",
        ContextPolicy::Clear,
    );
    for run in ["run-tree", "run-switched", "run-cleared"] {
        assert_eq!(
            ledger
                .agent_chat_workspace_for_run("conversation-tree", run)
                .unwrap(),
            WorkspaceRecord {
                workspace_id: "workspace-parent".into(),
                canonical_path: worktree().path,
            },
            "{run}"
        );
    }
    let summary = ledger.read_agent_chat_summary("conversation-tree").unwrap();
    assert_eq!(summary.workspace_id.as_deref(), Some("workspace-parent"));
    assert_eq!(summary.workspace_path.as_deref(), Some("/projects/my repo"));
    assert_eq!(summary.worktree, Some(worktree()));
    assert_eq!(summary.execution_path(), Some(worktree().path.as_str()));
}

#[test]
fn a_plain_conversation_has_no_worktree_and_runs_in_its_workspace() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let create = command("plain");
    ledger
        .create_agent_chat_conversation_in_workspace(&create, &workspace())
        .unwrap();
    let summary = ledger
        .read_agent_chat_summary("conversation-plain")
        .unwrap();
    assert_eq!(summary.worktree, None);
    assert_eq!(summary.execution_path(), Some("/projects/my repo"));
    assert!(
        serde_json::to_value(&summary)
            .unwrap()
            .get("worktree")
            .is_none()
    );
}

#[test]
fn a_retry_returns_the_same_conversation_and_cannot_rebind_its_worktree() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let create = command("retry");
    let first = ledger
        .create_agent_chat_conversation_placed(
            &create,
            &workspace(),
            Some(&worktree()),
            None,
            false,
        )
        .unwrap();
    let again = ledger
        .create_agent_chat_conversation_placed(
            &create,
            &workspace(),
            Some(&worktree()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(first.run_id, again.run_id);
    let mut other = worktree();
    other.path = "/elsewhere".into();
    assert!(
        ledger
            .create_agent_chat_conversation_placed(&create, &workspace(), Some(&other), None, false)
            .is_err()
    );
    assert!(
        ledger
            .create_agent_chat_conversation_in_workspace(&create, &workspace())
            .is_err()
    );
    assert!(
        ledger
            .create_agent_chat_conversation_placed(
                &command("blank"),
                &workspace(),
                Some(&AgentChatConversationWorktree {
                    path: " ".into(),
                    branch: "b".into(),
                }),
                None,
                false,
            )
            .is_err()
    );
}

#[test]
fn an_existing_database_without_the_worktree_table_gains_it_on_open() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    drop(SqliteLedger::open(&path).unwrap());
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("DROP TABLE agent_chat_conversation_worktrees")
        .unwrap();
    drop(connection);
    let ledger = SqliteLedger::open(&path).unwrap();
    ledger
        .create_agent_chat_conversation_placed(
            &command("upgraded"),
            &workspace(),
            Some(&worktree()),
            None,
            false,
        )
        .unwrap();
    assert_eq!(
        ledger
            .agent_chat_workspace_for_run("conversation-upgraded", "run-upgraded")
            .unwrap()
            .canonical_path,
        worktree().path
    );
}
