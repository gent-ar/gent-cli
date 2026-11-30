use gent_ports::{
    AgentChatPromptLedger, AgentChatWorkspaceLedger, ConversationActivityLedger, Ledger,
    NormalizedSessionBatchLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, ConversationActivityFact, ConversationActivityScope,
    HostEpoch, NormalizedLifecycleSignal, NormalizedProviderEvent, NormalizedSessionBatch,
    NormalizedSessionLifecycle, NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId,
    ToolActivity, ToolPhase, WorkspaceRecord,
};

#[path = "historical_tool_output/support.rs"]
mod support;
use support::{batch, prepared};

fn scope(turn: &str) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: "conversation-a".into(),
        run_id: "run-a".into(),
        turn_id: turn.into(),
        host_epoch: HostEpoch(1),
        cursor: 0,
    }
}

fn tool(
    turn: &str,
    index: u64,
    id: &str,
    phase: ToolPhase,
    parent: Option<&str>,
) -> NormalizedSessionBatch {
    let activity = ToolActivity {
        tool_use_id: id.into(),
        tool_name: if id.starts_with("agent") {
            "Agent"
        } else {
            "Bash"
        }
        .into(),
        phase,
        input: None,
        output_digest: None,
        parent_tool_use_id: parent.map(str::to_owned),
    };
    let mut value = batch(turn.into());
    value.lifecycle_event_id = format!("tool-lifecycle-{index}");
    value.lifecycle = NormalizedSessionLifecycle::Signal {
        signal: NormalizedLifecycleSignal::ToolActivity {
            activity: activity.clone(),
        },
    };
    value.transcript = None;
    value.activity_event_id = Some(format!("tool-activity-{index}"));
    value.activity = Some(ConversationActivityFact::ToolActivity {
        scope: scope(turn),
        activity,
    });
    value
}

fn output(turn: &str, index: u64, id: &str) -> NormalizedSessionBatch {
    let mut value = batch(turn.into());
    value.lifecycle_event_id = format!("output-lifecycle-{index}");
    value.lifecycle = NormalizedSessionLifecycle::Event {
        event: NormalizedProviderEvent::ToolOutputDelta {
            tool_use_id: id.into(),
            text: "child said".into(),
            is_partial: false,
        },
    };
    value.transcript = None;
    value.activity_event_id = Some(format!("output-activity-{index}"));
    value.activity = Some(ConversationActivityFact::ToolOutput {
        scope: scope(turn),
        tool_use_id: id.into(),
        text: "child said".into(),
        is_partial: false,
        source_lifecycle_event_id: None,
    });
    value
}

fn tools(ledger: &SqliteLedger) -> Vec<(String, String, String, Option<String>)> {
    ledger
        .read_conversation_activity_page("conversation-a", "run-a", 0, 64)
        .unwrap()
        .facts
        .into_iter()
        .filter_map(|fact| match fact {
            ConversationActivityFact::ToolActivity { scope, activity } => Some((
                scope.turn_id,
                activity.tool_use_id,
                format!("{:?}", activity.phase),
                activity.parent_tool_use_id,
            )),
            ConversationActivityFact::ToolOutput {
                scope, tool_use_id, ..
            } => Some((scope.turn_id, tool_use_id, "Output".into(), None)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_background_agent_files_its_later_work_under_the_turn_that_spawned_it() {
    let (ledger, spawning) = prepared();
    for value in [
        tool(&spawning, 1, "agent-1", ToolPhase::Started, None),
        tool(&spawning, 2, "agent-1", ToolPhase::Background, None),
    ] {
        ledger.append_normalized_session_batch(&value).unwrap();
    }
    let current = ledger
        .start_provider_turn("conversation-a", "run-a", HostEpoch(1))
        .unwrap();
    for value in [
        tool(&current, 3, "child-1", ToolPhase::Started, Some("agent-1")),
        tool(
            &current,
            4,
            "child-1",
            ToolPhase::Completed,
            Some("agent-1"),
        ),
        output(&current, 5, "agent-1"),
        tool(&current, 6, "own-1", ToolPhase::Started, None),
    ] {
        ledger.append_normalized_session_batch(&value).unwrap();
    }
    let child = |phase: &str| {
        (
            spawning.clone(),
            "child-1".to_owned(),
            phase.to_owned(),
            Some("agent-1".to_owned()),
        )
    };
    assert_eq!(
        tools(&ledger)[2..],
        [
            child("Started"),
            child("Completed"),
            (spawning.clone(), "agent-1".into(), "Output".into(), None),
            (current.clone(), "own-1".into(), "Started".into(), None),
        ]
    );
}

#[test]
fn a_repeated_subagent_tool_start_without_its_parent_is_the_same_start() {
    let (ledger, turn) = prepared();
    let first = ledger
        .append_normalized_session_batch(&tool(
            &turn,
            1,
            "child-1",
            ToolPhase::Started,
            Some("agent-1"),
        ))
        .unwrap();
    let repeated = ledger
        .append_normalized_session_batch(&tool(&turn, 2, "child-1", ToolPhase::Started, None))
        .unwrap();
    ledger
        .append_normalized_session_batch(&tool(&turn, 3, "child-1", ToolPhase::Completed, None))
        .unwrap();
    assert_eq!(repeated.activity_cursor, first.activity_cursor);
    let parent = Some("agent-1".to_owned());
    assert_eq!(
        tools(&ledger),
        [
            (
                turn.clone(),
                "child-1".into(),
                "Started".into(),
                parent.clone()
            ),
            (turn.clone(), "child-1".into(), "Completed".into(), parent),
        ]
    );
}
