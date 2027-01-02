use std::{sync::mpsc, time::Duration};

use gent_ports::{
    AgentChatPromptDispatchLedger, Ledger, NormalizedSessionBatchLedger, RunLease,
    RunSessionBinding,
};
use gent_protocol::{
    AGENT_CHAT_CARRY_OVER_CAPABILITY, AGENT_CHAT_INTENTS_CAPABILITY, AgentChatCarryOver,
    AgentChatIntentFrame, conversation_links::ConversationHistoryRead,
};
use gent_types::*;
use serde_json::{Value, json};

use super::{
    RuntimeFacade, facade_with_hosts, root_with_selection, running_on, switch_wake_tests::Claude,
};
use crate::api::RuntimeApi;

const HOST: HostEpoch = HostEpoch(1);

async fn runtime(directory: &std::path::Path) -> (RuntimeFacade, mpsc::Receiver<()>) {
    let (woke, wakes) = mpsc::channel();
    (
        facade_with_hosts(directory, vec![Box::new(Claude(woke))]).await,
        wakes,
    )
}

fn source(runtime: &RuntimeFacade, workspace: &std::path::Path) -> AgentChatConversationId {
    let source = root_with_selection(
        runtime,
        "source",
        workspace,
        AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "haiku".into(),
            effort: AgentChatEffort::Low,
            mode: AgentChatMode::Ask,
        },
    );
    let message = running_on(runtime, &source, "source", AgentChatProvider::Claude);
    let ledger = runtime.conversation_links().unwrap();
    let state = runtime.thread_state(&source).unwrap();
    ledger
        .claim_run_lease(&RunLease {
            run_id: state.run_id.clone(),
            coordinator_id: "daemon".into(),
            host_epoch: HOST,
        })
        .unwrap();
    ledger
        .save_run_session_binding(&RunSessionBinding {
            run_id: state.run_id.clone(),
            provider_session_id: "session".into(),
        })
        .unwrap();
    let scope = super::super::conversation_links::scope_for(&state, HOST);
    ledger
        .append_normalized_session_batch(&NormalizedSessionBatch {
            coordinator_id: "daemon".into(),
            conversation_id: source.0.clone(),
            run_id: state.run_id.clone(),
            turn_id: scope.turn_id.clone(),
            host_epoch: HOST,
            lifecycle_event_id: "tasks".into(),
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::TurnStarted {
                    turn_id: scope.turn_id.clone(),
                },
            },
            transcript: None,
            activity_event_id: Some("tasks-activity".into()),
            activity: Some(ConversationActivityFact::ToolActivity {
                scope,
                activity: ToolActivity {
                    tool_use_id: "todos".into(),
                    tool_name: "TodoWrite".into(),
                    phase: ToolPhase::Started,
                    input: Some(json!({"todos": [{"content": "Ship it", "status": "pending"}]})),
                    output_digest: None,
                    parent_tool_use_id: None,
                },
            }),
        })
        .unwrap();
    ledger
        .settle_agent_chat_prompt_terminal(&message, "daemon", HOST, DurableTurnPhase::Completed)
        .unwrap();
    source
}

async fn carry(
    runtime: &RuntimeFacade,
    capabilities: &[&str],
    source: &AgentChatConversationId,
    receipt: &str,
) -> Value {
    let (mut reader, mut writer) = tokio::io::duplex(8192);
    let request = serde_json::to_value(AgentChatIntentFrame::CarryOverOpenTasks(
        AgentChatCarryOver {
            request_id: AgentChatRequestId(format!("request-{receipt}")),
            receipt_id: ReceiptId(receipt.into()),
            source_conversation_id: source.clone(),
        },
    ))
    .unwrap();
    let capabilities = CapabilitySet(capabilities.iter().map(|name| (*name).into()).collect());
    assert!(
        crate::agent_chat_transport::dispatch(&mut writer, runtime, &capabilities, &request)
            .await
            .unwrap()
    );
    gent_protocol::read_json_frame(&mut reader).await.unwrap()
}

const NEGOTIATED: [&str; 2] = [
    AGENT_CHAT_INTENTS_CAPABILITY,
    AGENT_CHAT_CARRY_OVER_CAPABILITY,
];

#[tokio::test(flavor = "multi_thread")]
async fn a_carry_over_is_negotiated_wakes_the_provider_and_repeats_its_target() {
    let directory = tempfile::tempdir().unwrap();
    let (runtime, wakes) = runtime(directory.path()).await;
    let source = source(&runtime, directory.path());
    let refused = carry(&runtime, &NEGOTIATED[..1], &source, "r1").await;
    assert_eq!(
        refused["body"]["code"], "unsupportedCapability",
        "{refused}"
    );
    while wakes.try_recv().is_ok() {}
    let carried = carry(&runtime, &NEGOTIATED, &source, "r1").await;
    assert_eq!(carried["type"], "openTasksCarriedOver", "{carried}");
    assert_eq!(carried["body"]["receipt"]["receiptId"], "r1");
    tokio::task::spawn_blocking(move || wakes.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .unwrap();
    let again = carry(&runtime, &NEGOTIATED, &source, "r2").await;
    assert_eq!(
        again["body"]["conversationId"],
        carried["body"]["conversationId"]
    );
    let target = AgentChatConversationId(
        carried["body"]["conversationId"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    let summary = |conversation: &AgentChatConversationId| {
        let reads = runtime.agent_chat_reads.as_ref().unwrap();
        reads.detail(&conversation.0).unwrap().summary
    };
    assert_eq!(
        summary(&source).carried_to.unwrap().conversation_id,
        target.0
    );
    assert!(summary(&target).carried_from.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_carry_over_is_no_link_but_its_target_can_read_the_source() {
    let directory = tempfile::tempdir().unwrap();
    let (runtime, _wakes) = runtime(directory.path()).await;
    let source = source(&runtime, directory.path());
    let carried = carry(&runtime, &NEGOTIATED, &source, "r1").await;
    let target = AgentChatConversationId(
        carried["body"]["conversationId"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    let links = runtime
        .agent_chat_intent(AgentChatIntentFrame::ListLinkedConversations {
            request_id: AgentChatRequestId("list".into()),
            conversation_id: target.clone(),
        })
        .unwrap();
    let [AgentChatIntentFrame::ConversationLinks { links, .. }] = links.as_slice() else {
        panic!("the links of a conversation are listed");
    };
    assert_eq!(links.parent, None);
    assert_eq!(
        links.carried_from.as_ref().unwrap().conversation_id,
        source.0
    );
    let read = |from: &AgentChatConversationId, target: &AgentChatConversationId| {
        runtime.agent_chat_intent(AgentChatIntentFrame::ReadConversationHistory(
            ConversationHistoryRead {
                request_id: AgentChatRequestId("history".into()),
                from_conversation_id: from.clone(),
                target_conversation_id: Some(target.clone()),
                before_ordinal: None,
                max_bytes: None,
            },
        ))
    };
    assert!(read(&target, &source).is_ok());
    assert_eq!(
        read(&source, &target).unwrap_err().code,
        "conversationHistoryOutOfScope"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_carry_over_reports_its_typed_code() {
    let directory = tempfile::tempdir().unwrap();
    let (runtime, _wakes) = runtime(directory.path()).await;
    let source = source(&runtime, directory.path());
    running_on(&runtime, &source, "busy", AgentChatProvider::Claude);
    let running = carry(&runtime, &NEGOTIATED, &source, "r1").await;
    assert_eq!(
        running["body"]["code"], "carryOverSourceRunning",
        "{running}"
    );
    let missing = AgentChatConversationId("missing".into());
    let missing = carry(&runtime, &NEGOTIATED, &missing, "r2").await;
    assert_eq!(missing["body"]["code"], "conversationNotFound", "{missing}");
}
