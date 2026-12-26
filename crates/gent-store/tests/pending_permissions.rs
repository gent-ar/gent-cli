use gent_ports::{
    ConversationActivityLedger, ConversationLedger, Ledger, PendingPermissionLedger, RunRecord,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatDecisionId, AgentChatRunId, ConversationActivityFact,
    ConversationRecord, HostEpoch, PermissionCategory, PermissionDecisionBinding,
    PermissionDecisionRequest, PermissionRequest, PermissionRequestDigest,
};
use rusqlite::Connection;

fn request(conversation_id: &str, run_id: &str) -> PermissionDecisionRequest {
    PermissionDecisionRequest {
        binding: PermissionDecisionBinding {
            decision_id: AgentChatDecisionId("0".into()),
            request_idempotency_key: format!("codex:{run_id}:0"),
            conversation_id: AgentChatConversationId(conversation_id.into()),
            run_id: AgentChatRunId(run_id.into()),
            turn_id: format!("turn-{run_id}"),
            policy_id: "policy-1".into(),
            policy_revision: 1,
            host_epoch: HostEpoch(1),
            request_digest_sha256: PermissionRequestDigest("a".repeat(64)),
        },
        request: PermissionRequest {
            tool_name: "shell".into(),
            category: PermissionCategory::Command,
            input: None,
            child_id: None,
        },
    }
}

#[test]
fn provider_request_ids_are_scoped_to_their_conversation_run() {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_conversation_run(
            &ConversationRecord {
                conversation_id: "conversation-1".into(),
            },
            &RunRecord {
                run_id: "run-1".into(),
                parent_run_id: None,
                provider: "codex".into(),
            },
        )
        .unwrap();
    ledger
        .create_run(&RunRecord {
            run_id: "run-2".into(),
            parent_run_id: Some("run-1".into()),
            provider: "codex".into(),
        })
        .unwrap();
    let first = request("conversation-1", "run-1");
    let second = request("conversation-1", "run-2");

    ledger.save_pending_permission(&first).unwrap();
    ledger.save_pending_permission(&second).unwrap();

    assert_eq!(
        ledger
            .pending_permission(&first.binding.conversation_id, &first.binding.run_id)
            .unwrap(),
        Some(first.clone())
    );
    assert_eq!(
        ledger
            .pending_permission(&second.binding.conversation_id, &second.binding.run_id)
            .unwrap(),
        Some(second.clone())
    );
    ledger.settle_pending_permission(&first.binding).unwrap();
    assert!(
        ledger
            .pending_permission(&second.binding.conversation_id, &second.binding.run_id)
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        ledger
            .read_conversation_activity_page("conversation-1", "run-2", 0, 8)
            .unwrap()
            .facts
            .as_slice(),
        [ConversationActivityFact::DecisionPending { request: Some(request), .. }]
            if **request == second
    ));
    assert!(matches!(
        ledger
            .read_conversation_activity_page("conversation-1", "run-1", 0, 8)
            .unwrap()
            .facts
            .as_slice(),
        [
            ConversationActivityFact::DecisionPending { request: Some(request), .. },
            ConversationActivityFact::DecisionSettled {
                outcome: Some(gent_types::DecisionOutcome::Cancelled),
                ..
            },
        ] if **request == first
    ));
}

#[test]
fn v17_pending_requests_survive_the_composite_identity_migration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE gent_schema (singleton INTEGER PRIMARY KEY, identity TEXT NOT NULL); \
             INSERT INTO gent_schema (singleton, identity) VALUES (1, 'gent-fresh-schema-v17'); \
             CREATE TABLE host_state (singleton INTEGER PRIMARY KEY, epoch INTEGER NOT NULL, ingress TEXT NOT NULL DEFAULT 'open'); \
             INSERT INTO host_state (singleton, epoch) VALUES (1, 1); \
             CREATE TABLE conversations (conversation_id TEXT PRIMARY KEY NOT NULL); \
             CREATE TABLE runs (run_id TEXT PRIMARY KEY NOT NULL); \
             CREATE TABLE events (cursor INTEGER PRIMARY KEY, event_id TEXT NOT NULL UNIQUE, receipt_id TEXT NOT NULL, host_epoch INTEGER NOT NULL, kind TEXT NOT NULL, payload TEXT NOT NULL); \
             CREATE TABLE agent_chat_conversations (conversation_id TEXT PRIMARY KEY NOT NULL); \
             CREATE TABLE agent_chat_projection_events (cursor INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id TEXT NOT NULL, source_event_id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, payload TEXT NOT NULL); \
             CREATE TABLE pending_provider_permissions (decision_id TEXT PRIMARY KEY NOT NULL, conversation_id TEXT NOT NULL, run_id TEXT NOT NULL, binding_json TEXT NOT NULL, request_json TEXT NOT NULL, UNIQUE(conversation_id, run_id)); \
             INSERT INTO conversations VALUES ('conversation-1'); \
             INSERT INTO runs VALUES ('run-1'); \
             INSERT INTO pending_provider_permissions VALUES ('0', 'conversation-1', 'run-1', '{}', '{\"request\":\"kept\"}');",
        )
        .unwrap();
    drop(connection);

    drop(SqliteLedger::open(&path).unwrap());

    let connection = Connection::open(path).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT identity FROM gent_schema WHERE singleton = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "gent-fresh-schema-v38"
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT request_json FROM pending_provider_permissions",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "{\"request\":\"kept\"}"
    );
    let primary_key: Vec<String> = connection
        .prepare("SELECT name FROM pragma_table_info('pending_provider_permissions') WHERE pk > 0 ORDER BY pk")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(primary_key, ["conversation_id", "run_id", "decision_id"]);
}

#[test]
fn a_delivered_answer_settles_its_row_and_grant_once_and_is_idempotent() {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_conversation_run(
            &ConversationRecord {
                conversation_id: "conversation-1".into(),
            },
            &RunRecord {
                run_id: "run-1".into(),
                parent_run_id: None,
                provider: "codex".into(),
            },
        )
        .unwrap();
    gent_ports::WorkspaceLedger::create_workspace(
        &ledger,
        &gent_types::WorkspaceRecord {
            workspace_id: "workspace".into(),
            canonical_path: "/workspace".into(),
        },
    )
    .unwrap();
    let pending = request("conversation-1", "run-1");
    ledger.save_pending_permission(&pending).unwrap();
    let grant = gent_types::PolicyRecord {
        policy_id: "granted".into(),
        workspace_id: "workspace".into(),
        scope: gent_types::PolicyScope::ProviderPermissions,
        revision: 1,
        mode: gent_types::PermissionMode::AskEveryTime,
        containment: gent_types::Containment::Sandboxed,
        allowed_tools: vec!["shell".into()],
        allowed_categories: vec![],
        allowed_commands: Vec::new(),
    };

    for _ in 0..2 {
        ledger
            .settle_delivered_permission(
                &pending.binding,
                Some(&grant),
                gent_types::DecisionOutcome::Skipped,
                &[],
            )
            .unwrap();
    }

    assert!(
        ledger
            .pending_permission(&pending.binding.conversation_id, &pending.binding.run_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        gent_ports::PolicyLedger::current_policy(
            &ledger,
            "workspace",
            gent_types::PolicyScope::ProviderPermissions
        )
        .unwrap(),
        Some(grant)
    );
    let settled = ledger
        .read_conversation_activity_page("conversation-1", "run-1", 0, 64)
        .unwrap()
        .facts
        .into_iter()
        .filter_map(|fact| match fact {
            ConversationActivityFact::DecisionSettled { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(settled, [Some(gent_types::DecisionOutcome::Skipped)]);
    let value = serde_json::to_value(
        ledger
            .read_conversation_activity_page("conversation-1", "run-1", 0, 64)
            .unwrap()
            .facts
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["outcome"], "skipped");
}

#[test]
fn permission_settlement_projects_the_typed_outcome() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    ledger
        .create_conversation_run(
            &ConversationRecord {
                conversation_id: "conversation-1".into(),
            },
            &RunRecord {
                run_id: "run-1".into(),
                parent_run_id: None,
                provider: "codex".into(),
            },
        )
        .unwrap();
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(
        "INSERT INTO agent_chat_conversations (conversation_id, root_run_id, provider, model, effort, mode) VALUES ('conversation-1', 'run-1', 'codex', 'm', 'e', 'x');"
    ).unwrap();
    let pending = request("conversation-1", "run-1");
    ledger.save_pending_permission(&pending).unwrap();
    ledger.settle_pending_permission(&pending.binding).unwrap();
    let outcome: String = connection.query_row(
        "SELECT json_extract(payload, '$.activity.outcome') FROM agent_chat_projection_events WHERE json_extract(payload, '$.activity.type') = 'decisionSettled'",
        [],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(outcome, "cancelled");
}
