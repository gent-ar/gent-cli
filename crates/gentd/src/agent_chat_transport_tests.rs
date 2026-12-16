use gent_protocol::{
    AGENT_CHAT_INTENTS_CAPABILITY, AgentChatIntentFrame, AgentChatSubscriptionEnd, WireFrame,
    read_frame, read_json_frame,
};
use gent_types::{
    AgentChatConversationId, AgentChatRequestId, CapabilitySet, NormalizedTranscriptEvent,
    NormalizedTranscriptKind, Receipt, ReceiptId, ReceiptStatus,
};
use serde_json::json;
use tokio::io::duplex;

use crate::agent_chat_intent_error::AgentChatIntentError;
use crate::agent_chat_transport::{IntentPort, dispatch_port, waiting_frame};

#[derive(Clone)]
struct FakePort;

#[test]
fn a_prompt_uses_the_blocking_worker_only_with_the_chat_intent_capability() {
    assert!(waiting_frame(&capabilities(), &prompt()).is_some());
    assert!(waiting_frame(&CapabilitySet::default(), &prompt()).is_none());
}

impl IntentPort for FakePort {
    fn exchange(
        &self,
        request: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        match request {
            AgentChatIntentFrame::CreateConversation {
                request_id,
                receipt_id,
                ..
            } => Ok(vec![AgentChatIntentFrame::Created {
                request_id,
                receipt: receipt(receipt_id),
                conversation_id: AgentChatConversationId("conversation-1".into()),
                run_id: gent_types::AgentChatRunId("run-1".into()),
            }]),
            AgentChatIntentFrame::SendPrompt {
                request_id,
                receipt_id,
                ..
            }
            | AgentChatIntentFrame::SendPromptWithTools {
                request_id,
                receipt_id,
                ..
            }
            | AgentChatIntentFrame::QueuePromptWithTools {
                request_id,
                receipt_id,
                ..
            } => Ok(vec![accepted(request_id, receipt_id)]),
            AgentChatIntentFrame::CancelQueuedPrompt {
                request_id,
                receipt_id,
                conversation_id,
                message_id,
            } if message_id == "message-queued" => {
                Ok(vec![AgentChatIntentFrame::QueuedPromptCanceled {
                    request_id,
                    receipt: receipt(receipt_id),
                    conversation_id,
                    message_id,
                }])
            }
            AgentChatIntentFrame::CancelQueuedPrompt { .. } => {
                Err(gent_types::AgentChatRejection::QueuedPromptNotCancelable.into())
            }
            AgentChatIntentFrame::SteerQueuedPrompt {
                request_id,
                receipt_id,
                conversation_id,
                message_id,
            } if message_id == "message-queued" => {
                Ok(vec![AgentChatIntentFrame::QueuedPromptSteered {
                    request_id,
                    receipt: receipt(receipt_id),
                    conversation_id,
                    message_id,
                }])
            }
            AgentChatIntentFrame::SteerQueuedPrompt { .. } => {
                Err(gent_types::AgentChatRejection::QueuedPromptNotSteerable.into())
            }
            AgentChatIntentFrame::SwitchSelection { parent_run_id, .. }
                if parent_run_id.0 == "run-stale" =>
            {
                Err(gent_types::AgentChatRejection::SelectionSwitchParentNotCurrent.into())
            }
            AgentChatIntentFrame::SwitchSelection {
                request_id,
                receipt_id,
                conversation_id,
                parent_run_id,
                context_policy,
                ..
            } => Ok(vec![AgentChatIntentFrame::Switched {
                request_id,
                receipt: receipt(receipt_id),
                conversation_id,
                parent_run_id,
                run_id: gent_types::AgentChatRunId("run-2".into()),
                context_policy,
                context_through_ordinal: match context_policy {
                    gent_types::ContextPolicy::Clear => 0,
                    gent_types::ContextPolicy::Preserve => 3,
                },
            }]),
            AgentChatIntentFrame::Subscribe { request_id, .. } => Ok(vec![
                AgentChatIntentFrame::SubscriptionEvent {
                    request_id: request_id.clone(),
                    event: NormalizedTranscriptEvent {
                        cursor: 2,
                        event_id: "event-2".into(),
                        turn_id: "turn-1".into(),
                        run_id: "run-1".into(),
                        kind: NormalizedTranscriptKind::AssistantMessage,
                        text: "hello".into(),
                        is_partial: false,
                        failure_code: None,
                        resets_at: None,
                        recorded_at_unix_ms: None,
                        origin: None,
                        attachments: Vec::new(),
                    },
                },
                AgentChatIntentFrame::SubscriptionEnded {
                    request_id,
                    reason: AgentChatSubscriptionEnd::ServerClosing,
                },
            ]),
            _ => Err("observer-disabled".into()),
        }
    }
}

#[derive(Clone)]
struct BadReceiptPort;

impl IntentPort for BadReceiptPort {
    fn exchange(
        &self,
        _: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        Ok(vec![accepted(
            AgentChatRequestId("wrong-request".into()),
            ReceiptId("wrong-receipt".into()),
        )])
    }
}

#[derive(Clone)]
struct ObserverPort;

impl IntentPort for ObserverPort {
    fn exchange(
        &self,
        _: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        Err("observer-disabled".into())
    }
}

fn accepted(request_id: AgentChatRequestId, receipt_id: ReceiptId) -> AgentChatIntentFrame {
    AgentChatIntentFrame::Accepted {
        request_id,
        receipt: receipt(receipt_id),
        conversation_id: gent_types::AgentChatConversationId("conversation-1".into()),
        run_id: gent_types::AgentChatRunId("run-1".into()),
        turn_id: "turn-1".into(),
        message_id: "message-1".into(),
        delivery: gent_types::AgentChatPromptDelivery::AwaitingProvider,
    }
}

fn receipt(receipt_id: ReceiptId) -> Receipt {
    Receipt {
        receipt_id,
        idempotency_key: "retry-1".into(),
        status: ReceiptStatus::Accepted,
        host_epoch: gent_types::HostEpoch(1),
    }
}

fn capabilities() -> CapabilitySet {
    CapabilitySet(vec![AGENT_CHAT_INTENTS_CAPABILITY.into()])
}

fn prompt() -> serde_json::Value {
    json!({ "type": "sendPrompt", "body": { "requestId": "request-1", "receiptId": "receipt-1", "conversationId": "conversation-1", "text": "hello", "attachmentIds": [] } })
}

#[tokio::test]
async fn prompt_reply_requires_a_correlated_receipt() {
    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &prompt())
            .await
            .unwrap()
    );
    assert!(
        matches!(read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(), AgentChatIntentFrame::Accepted { request_id, receipt, conversation_id, run_id, turn_id, delivery: gent_types::AgentChatPromptDelivery::AwaitingProvider, .. } if request_id.0 == "request-1" && receipt.receipt_id.0 == "receipt-1" && conversation_id.0 == "conversation-1" && run_id.0 == "run-1" && turn_id == "turn-1")
    );
}

#[tokio::test]
async fn disk_full_rejects_the_prompt_and_the_transport_can_accept_a_later_request() {
    #[derive(Clone)]
    struct Full;
    impl IntentPort for Full {
        fn exchange(
            &self,
            _: AgentChatIntentFrame,
        ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
            Err(gent_runtime::RuntimeError::Ledger(gent_ports::LedgerError::storage_full()).into())
        }
    }

    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(&mut writer, &Full, &capabilities(), &prompt())
            .await
            .unwrap()
    );
    assert!(matches!(
        read_frame(&mut reader).await.unwrap(),
        WireFrame::Error { code, message } if code == "storageFull" && message.contains("Free some disk space")
    ));
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &prompt())
            .await
            .unwrap()
    );
    assert!(matches!(
        read_json_frame::<_, AgentChatIntentFrame>(&mut reader)
            .await
            .unwrap(),
        AgentChatIntentFrame::Accepted { .. }
    ));
}

#[tokio::test]
async fn create_reply_includes_durable_conversation_and_run_identities() {
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "createConversation", "body": { "requestId": "create-1", "receiptId": "receipt-1", "workspacePath": "/workspace", "selection": { "provider": "claude", "model": "haiku", "effort": "low", "mode": "ask" } } });
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(
        matches!(read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(), AgentChatIntentFrame::Created { conversation_id, run_id, .. } if conversation_id.0 == "conversation-1" && run_id.0 == "run-1")
    );
}

#[tokio::test]
async fn switch_reply_binds_the_expected_parent_and_new_child_run() {
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "switchSelection", "body": {
        "requestId": "switch-1", "receiptId": "receipt-1", "conversationId": "conversation-1",
        "parentRunId": "run-1", "selection": { "provider": "codex", "model": "gpt-5.6", "effort": "high", "mode": "agent" }, "contextPolicy": "clear"
    } });
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(matches!(
        read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(),
        AgentChatIntentFrame::Switched { parent_run_id, run_id, context_policy: gent_types::ContextPolicy::Clear, context_through_ordinal, .. }
            if parent_run_id.0 == "run-1" && run_id.0 == "run-2" && context_through_ordinal == 0
    ));
}

#[tokio::test]
async fn clear_switch_with_inherited_history_is_rejected() {
    #[derive(Clone)]
    struct BadClearPort;
    impl IntentPort for BadClearPort {
        fn exchange(
            &self,
            request: AgentChatIntentFrame,
        ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
            let AgentChatIntentFrame::SwitchSelection {
                request_id,
                receipt_id,
                conversation_id,
                parent_run_id,
                context_policy,
                ..
            } = request
            else {
                return Err("unexpected request".into());
            };
            Ok(vec![AgentChatIntentFrame::Switched {
                request_id,
                receipt: receipt(receipt_id),
                conversation_id,
                parent_run_id,
                run_id: gent_types::AgentChatRunId("run-2".into()),
                context_policy,
                context_through_ordinal: 1,
            }])
        }
    }
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "switchSelection", "body": {
        "requestId": "switch-1", "receiptId": "receipt-1", "conversationId": "conversation-1",
        "parentRunId": "run-1", "selection": { "provider": "codex", "model": "gpt-5.6", "effort": "high", "mode": "agent" }, "contextPolicy": "clear"
    } });
    assert!(
        dispatch_port(&mut writer, &BadClearPort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(matches!(
        read_frame(&mut reader).await.unwrap(),
        WireFrame::Error { code, .. } if code == "invalidAgentChatResponse"
    ));
}

#[tokio::test]
async fn mismatched_receipt_is_rejected_before_it_reaches_the_client() {
    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(&mut writer, &BadReceiptPort, &capabilities(), &prompt())
            .await
            .unwrap()
    );
    assert!(
        matches!(read_frame(&mut reader).await.unwrap(), WireFrame::Error { code, .. } if code == "invalidAgentChatResponse")
    );
}

#[tokio::test]
async fn subscription_reply_is_cursor_ordered_and_explicitly_terminal() {
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "subscribe", "body": { "requestId": "request-2", "conversationId": "conversation-1", "afterCursor": 1 } });
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(
        matches!(read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(), AgentChatIntentFrame::SubscriptionEvent { event, .. } if event.cursor == 2)
    );
    assert!(matches!(
        read_json_frame::<_, AgentChatIntentFrame>(&mut reader)
            .await
            .unwrap(),
        AgentChatIntentFrame::SubscriptionEnded { .. }
    ));
}

#[tokio::test]
async fn absent_capability_leaves_the_frame_for_the_generic_rejection_path() {
    let (_, mut writer) = duplex(4096);
    assert!(
        !dispatch_port(&mut writer, &FakePort, &CapabilitySet::default(), &prompt())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn observer_port_error_is_a_protocol_error_without_a_provider_effect() {
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "createConversation", "body": { "requestId": "r", "receiptId": "x", "workspacePath": "/workspace", "selection": { "provider": "claude", "model": "haiku", "effort": "low", "mode": "ask" } } });
    assert!(
        dispatch_port(&mut writer, &ObserverPort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(
        matches!(read_frame(&mut reader).await.unwrap(), WireFrame::Error { code, message } if code == "agentChatRejected" && message == "observer-disabled")
    );
}

#[test]
fn prompt_fixture_has_one_conversation_identity() {
    assert!(serde_json::from_value::<AgentChatIntentFrame>(prompt()).is_ok());
    assert_eq!(
        AgentChatConversationId("conversation-1".into()).0,
        "conversation-1"
    );
}

#[tokio::test]
async fn tool_bearing_prompts_are_client_requests_with_correlated_receipts() {
    for kind in ["sendPromptWithTools", "queuePromptWithTools"] {
        let (mut reader, mut writer) = duplex(4096);
        let request = json!({ "type": kind, "body": {
            "requestId": "request-tools", "receiptId": "receipt-tools", "conversationId": "conversation-1",
            "text": "use the docs", "attachmentIds": [], "toolSourceIds": ["mcp:docs"]
        } });
        assert!(
            dispatch_port(&mut writer, &FakePort, &capabilities(), &request)
                .await
                .unwrap()
        );
        assert!(matches!(
            read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(),
            AgentChatIntentFrame::Accepted { request_id, receipt, .. }
                if request_id.0 == "request-tools" && receipt.receipt_id.0 == "receipt-tools"
        ));
    }
}

#[tokio::test]
async fn queued_prompt_cancellation_replies_or_rejects_with_a_typed_code() {
    let cancel = |message: &str| {
        json!({ "type": "cancelQueuedPrompt", "body": {
            "requestId": "cancel-1", "receiptId": "receipt-cancel", "conversationId": "conversation-1",
            "messageId": message
        } })
    };
    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(
            &mut writer,
            &FakePort,
            &capabilities(),
            &cancel("message-queued")
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(),
        AgentChatIntentFrame::QueuedPromptCanceled { message_id, receipt, .. }
            if message_id == "message-queued" && receipt.receipt_id.0 == "receipt-cancel"
    ));
    assert!(
        dispatch_port(
            &mut writer,
            &FakePort,
            &capabilities(),
            &cancel("message-released")
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        read_frame(&mut reader).await.unwrap(),
        WireFrame::Error { code, .. } if code == "queuedPromptNotCancelable"
    ));
}

#[tokio::test]
async fn queued_prompt_steer_replies_or_rejects_with_a_typed_code() {
    let steer = |message: &str| {
        json!({ "type": "steerQueuedPrompt", "body": {
            "requestId": "steer-1", "receiptId": "receipt-steer", "conversationId": "conversation-1",
            "messageId": message
        } })
    };
    let (mut reader, mut writer) = duplex(4096);
    assert!(
        dispatch_port(
            &mut writer,
            &FakePort,
            &capabilities(),
            &steer("message-queued")
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        read_json_frame::<_, AgentChatIntentFrame>(&mut reader).await.unwrap(),
        AgentChatIntentFrame::QueuedPromptSteered { message_id, receipt, .. }
            if message_id == "message-queued" && receipt.receipt_id.0 == "receipt-steer"
    ));
    assert!(
        dispatch_port(
            &mut writer,
            &FakePort,
            &capabilities(),
            &steer("message-released")
        )
        .await
        .unwrap()
    );
    assert!(matches!(
        read_frame(&mut reader).await.unwrap(),
        WireFrame::Error { code, .. } if code == "queuedPromptNotSteerable"
    ));
}

#[tokio::test]
async fn stale_selection_switch_parent_is_a_typed_rejection() {
    let (mut reader, mut writer) = duplex(4096);
    let request = json!({ "type": "switchSelection", "body": {
        "requestId": "switch-stale", "receiptId": "receipt-stale", "conversationId": "conversation-1",
        "parentRunId": "run-stale", "selection": { "provider": "codex", "model": "gpt-5.6", "effort": "high", "mode": "agent" }, "contextPolicy": "preserve"
    } });
    assert!(
        dispatch_port(&mut writer, &FakePort, &capabilities(), &request)
            .await
            .unwrap()
    );
    assert!(matches!(
        read_frame(&mut reader).await.unwrap(),
        WireFrame::Error { code, message }
            if code == "selectionSwitchParentNotCurrent"
                && message == "the selection can change only from the conversation's current run"
    ));
}
