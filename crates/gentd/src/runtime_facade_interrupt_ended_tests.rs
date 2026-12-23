use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, ConversationActivityLedger,
    ConversationStateLedger, Ledger, RunLifecycleFactLedger, TranscriptLedger,
    UsageLimitResumeLedger,
};
use gent_protocol::AgentChatIntentFrame;
use gent_types::{
    AgentChatConversationId, AgentChatConversationStateChange, AgentChatFailureCode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, ConversationActivityFact, DurableTurnPhase, HostEpoch, NormalizedProviderEvent,
    NormalizedTranscriptAppend, NormalizedTranscriptKind, ProviderFailureClassification, ReceiptId,
    RunLifecycleFact,
};

use super::{RuntimeFacade, facade, root, running};
use crate::api::RuntimeApi;

pub(super) fn status_turn(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> (String, String) {
    let status = runtime.conversation_status(&conversation.0).unwrap();
    let run = status
        .runs
        .into_iter()
        .find(|run| run.active_turn_id.is_some())
        .expect("the status read names the active turn");
    (run.run_id, run.active_turn_id.unwrap())
}

fn open_child(runtime: &RuntimeFacade, run_id: &str) {
    let ledger = runtime.conversation_links().unwrap();
    let event = NormalizedProviderEvent::ChildStarted {
        child_id: "background".into(),
        parent_tool_use_id: "tool".into(),
    };
    let cursor = ledger
        .append_event(&gent_types::Event {
            cursor: 0,
            event_id: "child-started".into(),
            receipt_id: ReceiptId("child-receipt".into()),
            host_epoch: HostEpoch(1),
            kind: "providerLifecycle".into(),
            payload: serde_json::json!({ "runId": run_id, "event": event }),
        })
        .unwrap()
        .cursor;
    ledger
        .append_run_lifecycle_fact(&RunLifecycleFact {
            run_id: run_id.into(),
            event_id: "child-started".into(),
            host_epoch: HostEpoch(1),
            cursor,
            lifecycle: gent_types::NormalizedSessionLifecycle::Event { event },
        })
        .unwrap();
}

async fn interrupt_wire(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
    run_id: &str,
    turn_id: &str,
) -> serde_json::Value {
    let error = runtime
        .agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId(format!("interrupt-{turn_id}")),
            receipt_id: ReceiptId(format!("interrupt-receipt-{turn_id}")),
            conversation_id: conversation.clone(),
            run_id: AgentChatRunId(run_id.into()),
            expected_turn_id: Some(turn_id.into()),
        })
        .expect_err("an interrupt of an ended turn is rejected");
    let mut bytes = Vec::new();
    error.write(&mut bytes).await.unwrap();
    serde_json::from_slice(&bytes[4..]).unwrap()
}

#[tokio::test]
async fn interrupting_a_turn_that_already_ended_says_so_and_reports_background_work() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let conversation = root(&runtime, "top", directory.path());
    let prompt = running(&runtime, &conversation, "top");
    let (run_id, turn_id) = status_turn(&runtime, &conversation);
    runtime
        .conversation_links()
        .unwrap()
        .settle_agent_chat_prompt_terminal(
            &prompt,
            "daemon",
            HostEpoch(1),
            DurableTurnPhase::Completed,
        )
        .unwrap();

    let idle = interrupt_wire(&runtime, &conversation, &run_id, &turn_id).await;
    assert_eq!(
        idle,
        serde_json::json!({"type": "error", "body": {
            "code": "interruptTurnEnded",
            "message": "the interrupted turn already ended",
            "interrupt": {
                "conversationId": conversation.0,
                "runId": run_id,
                "turnId": turn_id,
                "turnPhase": "completed",
                "backgroundWorkRunning": false
            }
        }})
    );

    open_child(&runtime, &run_id);
    let background = interrupt_wire(&runtime, &conversation, &run_id, &turn_id).await;
    assert_eq!(
        background["body"]["interrupt"]["backgroundWorkRunning"],
        true
    );

    let stopped = runtime
        .agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId("stop-background".into()),
            receipt_id: ReceiptId("stop-background-receipt".into()),
            conversation_id: conversation.clone(),
            run_id: AgentChatRunId(run_id),
            expected_turn_id: None,
        })
        .unwrap();
    assert!(matches!(
        stopped.as_slice(),
        [AgentChatIntentFrame::Interrupted { .. }]
    ));
}

#[tokio::test]
async fn stopping_a_usage_limited_turn_that_already_ended_cancels_its_resume() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let conversation = root(&runtime, "top", directory.path());
    let prompt = running(&runtime, &conversation, "top");
    let (run_id, turn_id) = status_turn(&runtime, &conversation);
    let ledger = runtime.conversation_links().unwrap();
    ledger
        .change_conversation_state(
            &ReceiptId("opt-in".into()),
            HostEpoch(1),
            &conversation,
            &AgentChatConversationStateChange::ResumeAtReset { enabled: true },
            1,
        )
        .unwrap();
    ledger
        .append_normalized_transcript(
            &conversation,
            &NormalizedTranscriptAppend {
                event_id: AgentChatFailureCode::provider_failure_event_id(
                    ProviderFailureClassification::RateLimited,
                    Some(100),
                    "limited",
                ),
                turn_id: turn_id.clone(),
                run_id: run_id.clone(),
                kind: NormalizedTranscriptKind::Notice,
                text: "limited".into(),
                is_partial: false,
            },
        )
        .unwrap();
    ledger
        .settle_agent_chat_prompt_terminal(
            &prompt,
            "daemon",
            HostEpoch(1),
            DurableTurnPhase::Failed,
        )
        .unwrap();
    ledger.schedule_usage_limit_resumes(1).unwrap();
    assert!(ledger.next_conversation_deadline().unwrap().is_some());

    interrupt_wire(&runtime, &conversation, &run_id, &turn_id).await;

    assert_eq!(ledger.next_conversation_deadline().unwrap(), None);
}

#[tokio::test]
async fn stopping_a_turn_that_just_ended_returns_the_prompts_queued_behind_it() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let conversation = root(&runtime, "top", directory.path());
    let prompt = running(&runtime, &conversation, "top");
    let (run_id, turn_id) = status_turn(&runtime, &conversation);
    let ledger = runtime.conversation_links().unwrap();
    let queued = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("behind".into()),
            receipt_id: ReceiptId("behind-receipt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Queue,
            text: "then this".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    crate::readiness_test_support::release(ledger, &queued);
    ledger
        .settle_agent_chat_prompt_terminal(
            &prompt,
            "daemon",
            HostEpoch(1),
            DurableTurnPhase::Completed,
        )
        .unwrap();

    let stopped = runtime
        .agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId("late-stop".into()),
            receipt_id: ReceiptId("late-stop-receipt".into()),
            conversation_id: conversation.clone(),
            run_id: AgentChatRunId(run_id.clone()),
            expected_turn_id: Some(turn_id),
        })
        .unwrap();

    assert!(matches!(
        stopped.as_slice(),
        [AgentChatIntentFrame::Interrupted { .. }]
    ));
    let returned = ledger
        .read_conversation_activity_page(&conversation.0, &run_id, 0, 50)
        .unwrap()
        .facts
        .into_iter()
        .filter(|fact| {
            matches!(fact, ConversationActivityFact::PromptWithdrawn { message_id, .. }
                if *message_id == queued.message.message_id)
        })
        .count();
    assert_eq!(returned, 1);
    assert!(
        ledger
            .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Claurst)
            .unwrap()
            .is_none()
    );
}
