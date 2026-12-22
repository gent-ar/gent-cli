use gent_ports::ConversationLinkLedger;
use gent_types::{AgentChatRequestId, ConversationLink};

use super::*;

fn respond_linked(parent: &str, response: &PermissionDecisionResponse) -> AgentChatPermissionFrame {
    AgentChatPermissionFrame::RespondLinked {
        request_id: AgentChatRequestId("ipc".into()),
        receipt_id: ReceiptId("receipt".into()),
        parent_conversation_id: AgentChatConversationId(parent.into()),
        response: response.clone(),
    }
}

async fn answered(
    port: &StandaloneAgentChatPermissionPort,
    frame: AgentChatPermissionFrame,
) -> serde_json::Value {
    let (mut client, mut server) = duplex(16 * 1024);
    let raw = serde_json::to_value(frame).unwrap();
    assert!(dispatch_port(&mut server, port, &raw).await.unwrap());
    read_json_frame(&mut client).await.unwrap()
}

#[tokio::test]
async fn a_childs_request_is_answered_through_its_parent_and_through_no_other_chat() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let decision = codex_decision(&ledger);
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("parent-receipt".into()),
                idempotency_key: "parent-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("parent".into()),
                run_id: AgentChatRunId("parent-run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "haiku".into(),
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
    ledger
        .record_conversation_link(
            &ConversationLink {
                parent_conversation_id: "parent".into(),
                child_conversation_id: "conversation".into(),
                label: "worker".into(),
                created_run_id: "parent-run".into(),
                created_turn_id: "links:parent".into(),
                created_at_unix_seconds: 1,
            },
            &[],
            "link",
        )
        .unwrap();
    let responses = CodexResponses::default();
    let port = port_with(&ledger, Box::new(CodexHost(Arc::clone(&responses))));

    for stranger in ["conversation", "elsewhere"] {
        let refused = answered(&port, respond_linked(stranger, &decision)).await;
        assert!(
            refused.to_string().contains("agentChatPermissionNotLinked"),
            "{refused}"
        );
    }
    assert!(responses.lock().unwrap().is_empty());

    let accepted = answered(&port, respond_linked("parent", &decision)).await;
    assert_eq!(accepted["type"], "accepted", "{accepted}");
    assert_eq!(accepted["body"]["decisionId"], "request");
    assert_eq!(responses.lock().unwrap()[0].0, "run");
    assert_eq!(
        ledger
            .conversation_pending_permission(&AgentChatConversationId("conversation".into()))
            .unwrap(),
        None
    );
}
