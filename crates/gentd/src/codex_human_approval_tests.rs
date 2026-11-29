use gent_drivers::codex_control::{CodexControlDecision, parse};
use gent_drivers::codex_runner::CodexRunnerEffect;
use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{AgentChatWorkspaceLedger, PendingPermissionLedger, PolicyLedger};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatMode, AgentChatRunId,
    Containment, HostEpoch, PermissionCategory, PermissionMode, ReceiptId, WorkspaceRecord,
};
use serde_json::{Value, json};

use super::{host, save};
use crate::approved_codex_host::ApprovedCodexHost;
use crate::codex_prompt_lifecycle_tests::{Resolver, Runner, selection};

const MODES: [PermissionMode; 4] = [
    PermissionMode::AskEveryTime,
    PermissionMode::AutoAcceptEdits,
    PermissionMode::Autonomous,
    PermissionMode::Bypass,
];

fn approval(kind: Value) -> CodexRunnerEffect {
    CodexRunnerEffect::ControlRequest(
        parse(&json!({
            "id": "0",
            "method": "item/commandExecution/requestApproval",
            "params": {"itemId": "call-0", "kind": kind, "command": "git push --force"}
        }))
        .unwrap()
        .unwrap(),
    )
}

fn asked(
    chat: AgentChatMode,
    permission: PermissionMode,
    containment: Containment,
    kind: Value,
) -> (
    SqliteLedger,
    Runner,
    ApprovedCodexHost<SqliteLedger, Runner, Resolver>,
) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation_id = AgentChatConversationId("conversation-a".into());
    let mut chosen = selection();
    chosen.mode = chat;
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("conversation-receipt".into()),
                idempotency_key: "conversation-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId("run-a".into()),
                selection: chosen,
            },
            &WorkspaceRecord {
                workspace_id: "workspace-a".into(),
                canonical_path: "/workspace-a".into(),
            },
        )
        .unwrap();
    ledger
        .save_policy(&gent_types::PolicyRecord {
            policy_id: "policy-a".into(),
            workspace_id: "workspace-a".into(),
            scope: gent_types::PolicyScope::ProviderPermissions,
            revision: 1,
            mode: permission,
            containment,
            allowed_tools: vec![gent_drivers::codex_control::HUMAN_APPROVAL_TOOL.into()],
            allowed_categories: vec![PermissionCategory::Command],
            allowed_commands: vec![gent_types::CommandGrant {
                tool_name: gent_drivers::codex_control::HUMAN_APPROVAL_TOOL.into(),
                words: vec!["git".into()],
                any_arguments: true,
            }],
        })
        .unwrap();
    save(&ledger, &conversation_id, "prompt-1", "first");
    let runner = Runner::default();
    let mut host = host(&ledger, runner.clone());
    host.tick().unwrap();
    runner.state.lock().unwrap().effects.push_back(vec![
        CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
            provider_session_id: "thread-1".into(),
        }),
        approval(kind),
    ]);
    host.tick().unwrap();
    host.tick().unwrap();
    (ledger, runner, host)
}

fn pending(ledger: &SqliteLedger) -> Option<gent_types::PermissionDecisionRequest> {
    ledger
        .pending_permission(
            &AgentChatConversationId("conversation-a".into()),
            &AgentChatRunId("run-a".into()),
        )
        .unwrap()
}

#[test]
fn unrecognised_command_approval_kinds_wait_for_a_human_under_every_policy() {
    for kind in [json!("humanCommand"), json!("futureKind")] {
        for chat in [
            AgentChatMode::Agent,
            AgentChatMode::Ask,
            AgentChatMode::Plan,
        ] {
            for permission in MODES {
                for containment in [Containment::Unsandboxed, Containment::Sandboxed] {
                    let (ledger, runner, _host) =
                        asked(chat, permission, containment, kind.clone());
                    let waiting = pending(&ledger);
                    assert_eq!(
                        waiting
                            .map(|request| request.binding.decision_id.0)
                            .as_deref(),
                        Some("0"),
                        "{kind} {chat:?} {permission:?} {containment:?}"
                    );
                    assert!(
                        runner.state.lock().unwrap().controls.is_empty(),
                        "{kind} {chat:?} {permission:?} {containment:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_human_command_stays_waiting_when_the_policy_moves_to_bypass_and_takes_the_human_answer() {
    for decision in [CodexControlDecision::Allow, CodexControlDecision::Deny] {
        let (ledger, runner, mut host) = asked(
            AgentChatMode::Agent,
            PermissionMode::AskEveryTime,
            Containment::Unsandboxed,
            json!("humanCommand"),
        );
        let mut bypass = ledger
            .current_policy("workspace-a", gent_types::PolicyScope::ProviderPermissions)
            .unwrap()
            .unwrap();
        bypass.policy_id = "policy-b".into();
        bypass.revision = 2;
        bypass.mode = PermissionMode::Bypass;
        ledger.save_provider_permission_policy(&bypass).unwrap();
        host.tick().unwrap();
        host.tick().unwrap();
        let request = pending(&ledger).expect("still waiting for a human");
        assert!(runner.state.lock().unwrap().controls.is_empty());
        ledger.settle_pending_permission(&request.binding).unwrap();
        host.respond_permission("run-a", "0", decision, None)
            .unwrap();
        host.tick().unwrap();
        assert_eq!(
            runner.state.lock().unwrap().controls,
            [("0".to_owned(), decision)]
        );
    }
}

#[test]
fn ordinary_command_approvals_keep_the_grant_answers_a_human_approval_ignores() {
    for kind in [Value::Null, json!("command")] {
        let (ledger, runner, _host) = asked(
            AgentChatMode::Agent,
            PermissionMode::Bypass,
            Containment::Unsandboxed,
            kind.clone(),
        );
        assert!(pending(&ledger).is_none(), "{kind}");
        assert_eq!(
            runner.state.lock().unwrap().controls,
            [("0".to_owned(), CodexControlDecision::Allow)],
            "{kind}"
        );
        let (ledger, runner, _host) = asked(
            AgentChatMode::Ask,
            PermissionMode::Bypass,
            Containment::Unsandboxed,
            kind.clone(),
        );
        assert!(pending(&ledger).is_none(), "{kind}");
        assert_eq!(
            runner.state.lock().unwrap().controls,
            [("0".to_owned(), CodexControlDecision::Allow)],
            "{kind}"
        );
    }
}
