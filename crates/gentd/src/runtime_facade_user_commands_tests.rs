use std::time::{Duration, Instant};

use gent_protocol::{
    AGENT_CHAT_INTENTS_CAPABILITY, AGENT_CHAT_USER_COMMAND_CAPABILITY, AgentChatIntentFrame,
    AgentChatRunUserCommand, AgentChatStopUserCommand,
};
use gent_runtime::catalog::{
    RuntimeCapabilityFeature, RuntimeCapabilityProfile, declared_capabilities_with_profiles,
};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId,
    AgentChatSelection, CapabilitySet, ReceiptId,
};
use serde_json::Value;

use crate::runtime_facade::RuntimeFacade;
use crate::{CompatibilityAssessment, api::RuntimeApi, build_runtime};

const BOTH: [&str; 2] = [
    AGENT_CHAT_INTENTS_CAPABILITY,
    AGENT_CHAT_USER_COMMAND_CAPABILITY,
];

fn runtime(directory: &std::path::Path) -> RuntimeFacade {
    build_runtime(
        directory,
        &RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatProjection,
        ]),
        CompatibilityAssessment::default(),
    )
    .unwrap()
}

fn conversation(runtime: &RuntimeFacade, workspace: &std::path::Path) -> AgentChatConversationId {
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId("create".into()),
            receipt_id: ReceiptId("receipt-create".into()),
            workspace_path: workspace.to_string_lossy().into_owned(),
            selection: Some(AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "sonnet".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            }),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::Created {
            conversation_id, ..
        },
    ] = created.as_slice()
    else {
        panic!("a conversation must be created: {created:?}");
    };
    conversation_id.clone()
}

async fn exchange(
    runtime: &RuntimeFacade,
    capabilities: &[&str],
    frame: AgentChatIntentFrame,
) -> Value {
    let (mut reader, mut writer) = tokio::io::duplex(65_536);
    let request = serde_json::to_value(frame).unwrap();
    let capabilities = CapabilitySet(
        capabilities
            .iter()
            .map(|value| (*value).to_owned())
            .collect(),
    );
    assert!(
        crate::agent_chat_transport::dispatch_port(&mut writer, runtime, &capabilities, &request)
            .await
            .unwrap()
    );
    gent_protocol::read_json_frame::<_, Value>(&mut reader)
        .await
        .unwrap()
}

fn run(
    conversation_id: &AgentChatConversationId,
    receipt: &str,
    command: &str,
) -> AgentChatIntentFrame {
    AgentChatIntentFrame::RunUserCommand(AgentChatRunUserCommand {
        request_id: AgentChatRequestId(format!("request-{receipt}")),
        receipt_id: ReceiptId(receipt.into()),
        conversation_id: conversation_id.clone(),
        command: command.into(),
    })
}

fn stop(
    conversation_id: &AgentChatConversationId,
    receipt: &str,
    command_id: &str,
) -> AgentChatIntentFrame {
    AgentChatIntentFrame::StopUserCommand(AgentChatStopUserCommand {
        request_id: AgentChatRequestId(format!("request-{receipt}")),
        receipt_id: ReceiptId(receipt.into()),
        conversation_id: conversation_id.clone(),
        command_id: command_id.into(),
    })
}

fn activities(runtime: &RuntimeFacade, conversation_id: &AgentChatConversationId) -> Vec<Value> {
    let mut cursor = 0;
    let mut activities = Vec::new();
    loop {
        let page = gent_ports::AgentChatProjectionLedger::agent_chat_projection_page(
            &runtime.transcript_import_ledger,
            conversation_id,
            cursor,
            100,
        )
        .unwrap();
        activities.extend(
            page.events
                .iter()
                .filter(|event| event.kind == "activity")
                .map(|event| event.payload["activity"].clone()),
        );
        match page.next_after_cursor {
            Some(next) => cursor = next,
            None => return activities,
        }
    }
}

fn command_facts(
    runtime: &RuntimeFacade,
    conversation_id: &AgentChatConversationId,
    id: &str,
) -> Vec<Value> {
    activities(runtime, conversation_id)
        .into_iter()
        .filter(|activity| activity["commandId"] == id)
        .collect()
}

fn ended(runtime: &RuntimeFacade, conversation_id: &AgentChatConversationId, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(end) = command_facts(runtime, conversation_id, id)
            .into_iter()
            .find(|fact| fact["type"] == "userCommand" && fact["phase"] != "running")
        {
            return end;
        }
        assert!(Instant::now() < deadline, "the command never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn a_negotiated_command_is_receipted_runs_once_and_is_followed_to_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = conversation(&runtime, directory.path());
    assert!(
        declared_capabilities_with_profiles(&RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat
        ]))
        .0
        .iter()
        .any(|capability| capability == AGENT_CHAT_USER_COMMAND_CAPABILITY)
    );
    let refused = exchange(
        &runtime,
        &[AGENT_CHAT_INTENTS_CAPABILITY],
        run(&conversation_id, "c1", "echo hi"),
    )
    .await;
    assert_eq!(
        refused["body"]["code"], "unsupportedCapability",
        "{refused}"
    );
    let started = exchange(&runtime, &BOTH, run(&conversation_id, "c1", "echo hi")).await;
    assert_eq!(started["type"], "userCommandStarted", "{started}");
    assert_eq!(started["body"]["commandId"], "c1");
    assert_eq!(started["body"]["receipt"]["receiptId"], "c1");
    let replay = exchange(&runtime, &BOTH, run(&conversation_id, "c1", "echo hi")).await;
    assert_eq!(replay, started);
    let end = ended(&runtime, &conversation_id, "c1");
    assert_eq!(end["phase"], "done", "{end}");
    assert_eq!(end["exitCode"], 0);
    assert_eq!(end["output"].as_str().unwrap().trim(), "hi");
    let starts = command_facts(&runtime, &conversation_id, "c1")
        .into_iter()
        .filter(|fact| fact["type"] == "userCommand" && fact["phase"] == "running")
        .count();
    assert_eq!(starts, 1);
    assert!(
        activities(&runtime, &conversation_id)
            .iter()
            .all(|activity| activity["type"] != "promptQueued" && activity["type"] != "terminal"),
        "a command must not start a provider turn"
    );
}

#[tokio::test]
async fn a_running_command_can_be_stopped_once_and_then_reads_interrupted() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = conversation(&runtime, directory.path());
    let wait = if cfg!(windows) {
        "ping -n 60 127.0.0.1 > NUL"
    } else {
        "sleep 60"
    };
    let started = exchange(&runtime, &BOTH, run(&conversation_id, "c1", wait)).await;
    assert_eq!(started["type"], "userCommandStarted", "{started}");
    let stopped = exchange(&runtime, &BOTH, stop(&conversation_id, "s1", "c1")).await;
    assert_eq!(stopped["type"], "userCommandStopRequested", "{stopped}");
    assert_eq!(stopped["body"]["commandId"], "c1");
    let end = ended(&runtime, &conversation_id, "c1");
    assert_eq!(end["phase"], "interrupted", "{end}");
    let again = exchange(&runtime, &BOTH, stop(&conversation_id, "s2", "c1")).await;
    assert_eq!(again["body"]["code"], "nothingToInterrupt", "{again}");
}

#[tokio::test]
async fn an_invalid_command_or_unknown_conversation_is_refused_with_its_typed_code() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let conversation_id = conversation(&runtime, directory.path());
    for command in [
        "   ",
        "echo \0",
        &"x".repeat(gent_protocol::MAX_USER_COMMAND_BYTES + 1),
    ] {
        let refused = exchange(&runtime, &BOTH, run(&conversation_id, "bad", command)).await;
        assert_eq!(refused["body"]["code"], "userCommandInvalid", "{refused}");
    }
    let missing = AgentChatConversationId("missing".into());
    let unknown = exchange(&runtime, &BOTH, run(&missing, "c2", "echo hi")).await;
    assert_eq!(unknown["body"]["code"], "conversationNotFound", "{unknown}");
    assert!(command_facts(&runtime, &conversation_id, "bad").is_empty());
}

#[test]
fn a_conversation_without_a_workspace_runs_its_commands_in_the_home_directory() {
    let home = directories::BaseDirs::new()
        .unwrap()
        .home_dir()
        .to_path_buf();
    assert_eq!(super::working_directory(None), Some(home));
    let workspace = std::env::temp_dir().join("workspace");
    assert_eq!(
        super::working_directory(Some(workspace.to_string_lossy().into_owned())),
        Some(workspace)
    );
}
