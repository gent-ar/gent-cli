use gent_protocol::{
    AGENT_CHAT_INTENTS_CAPABILITY, AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY,
    AgentChatIntentFrame, read_json_frame,
};
use gent_types::{
    AgentChatConversationId, AgentChatRunId, CapabilitySet, HostEpoch, Receipt, ReceiptStatus,
};
use serde_json::{Value, json};
use tokio::io::duplex;

use crate::agent_chat_intent_error::AgentChatIntentError;
use crate::agent_chat_transport::{IntentPort, dispatch_port, waiting_frame};

#[derive(Clone)]
struct Port;

impl IntentPort for Port {
    fn exchange(
        &self,
        request: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        match request {
            AgentChatIntentFrame::DiscardConversation(discard) => {
                Ok(vec![AgentChatIntentFrame::ConversationDiscarded(discard)])
            }
            AgentChatIntentFrame::CreateConversation {
                request_id,
                receipt_id,
                ..
            } => Ok(vec![AgentChatIntentFrame::Created {
                request_id,
                receipt: Receipt {
                    receipt_id,
                    idempotency_key: "create".into(),
                    status: ReceiptStatus::Settled,
                    host_epoch: HostEpoch(1),
                },
                conversation_id: AgentChatConversationId("inline".into()),
                run_id: AgentChatRunId("run".into()),
            }]),
            _ => Err("unexpected".into()),
        }
    }
}

fn negotiated(temporary: bool) -> CapabilitySet {
    let mut capabilities = vec![AGENT_CHAT_INTENTS_CAPABILITY.into()];
    if temporary {
        capabilities.push(AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY.into());
    }
    CapabilitySet(capabilities)
}

async fn reply(capabilities: &CapabilitySet, request: &Value) -> Value {
    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(&mut writer, &Port, capabilities, request)
            .await
            .unwrap()
    );
    read_json_frame(&mut reader).await.unwrap()
}

fn unsupported(frame: &Value) -> bool {
    frame["type"] == "error" && frame["body"]["code"] == "unsupportedCapability"
}

#[tokio::test]
async fn a_temporary_create_and_a_discard_need_the_temporary_capability() {
    let discard = json!({"type": "discardConversation", "body": {"requestId": "d", "conversationId": "inline"}});
    let create = |temporary: bool| {
        json!({"type": "createConversation", "body": {
            "requestId": "c", "receiptId": "c", "workspacePath": "/w", "temporary": temporary
        }})
    };
    assert!(waiting_frame(&negotiated(false), &discard).is_none());
    assert!(waiting_frame(&negotiated(true), &discard).is_some());
    assert!(unsupported(&reply(&negotiated(false), &discard).await));
    assert!(unsupported(&reply(&negotiated(false), &create(true)).await));
    assert!(!unsupported(
        &reply(&negotiated(false), &create(false)).await
    ));
    assert!(!unsupported(&reply(&negotiated(true), &create(true)).await));
    assert_eq!(
        reply(&negotiated(true), &discard).await,
        json!({"type": "conversationDiscarded", "body": {"requestId": "d", "conversationId": "inline"}})
    );
}
