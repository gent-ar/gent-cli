use gent_ports::{
    AgentChatPromptLedger, AgentChatWorkspaceLedger, Ledger, NormalizedSessionBatchLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, ConversationActivityFact, ConversationActivityScope,
    HostEpoch, NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId, WorkspaceRecord,
};

#[path = "historical_tool_output/support.rs"]
mod support;
use support::{batch, prepared};

fn output(turn: &str, index: usize, text: &str, is_partial: bool) -> NormalizedSessionBatch {
    let mut value = batch(turn.into());
    value.lifecycle_event_id = format!("output-{index}");
    value.lifecycle = NormalizedSessionLifecycle::Event {
        event: NormalizedProviderEvent::ToolOutputDelta {
            tool_use_id: "command-1".into(),
            text: text.into(),
            is_partial,
        },
    };
    let transcript = value.transcript.as_mut().unwrap();
    transcript.event_id = format!("output-transcript-{index}");
    transcript.kind = NormalizedTranscriptKind::ToolActivity;
    transcript.text = text.into();
    transcript.is_partial = is_partial;
    value.activity_event_id = Some(format!("output-activity-{index}"));
    value.activity = Some(ConversationActivityFact::ToolOutput {
        scope: ConversationActivityScope {
            conversation_id: "conversation-a".into(),
            run_id: "run-a".into(),
            turn_id: turn.into(),
            host_epoch: HostEpoch(1),
            cursor: 0,
        },
        tool_use_id: "command-1".into(),
        text: text.into(),
        is_partial,
        source_lifecycle_event_id: None,
    });
    value
}

fn chunk(index: usize) -> String {
    let line = format!("line {index} é😀 output\n");
    line.repeat(8192 / line.len())
}

fn streamed(chunks: usize) -> (SqliteLedger, String) {
    let (ledger, turn) = prepared();
    let batches = (0..chunks)
        .map(|index| output(&turn, index, &chunk(index), true))
        .collect::<Vec<_>>();
    for slice in batches.chunks(512) {
        ledger.append_normalized_session_batches(slice).unwrap();
    }
    let expected = (0..chunks).map(chunk).collect::<String>();
    (ledger, expected)
}

#[test]
fn paging_a_long_command_reassembles_its_output_byte_for_byte() {
    let (ledger, expected) = streamed(1500);
    assert!(expected.len() > 10 * 1024 * 1024);
    let mut offset = 0;
    let mut joined = String::new();
    let mut pages = 0;
    loop {
        let page = ledger
            .tool_output_slice("conversation-a", "command-1", offset, 1024 * 1024 + 3)
            .unwrap();
        assert_eq!(page.offset, offset);
        assert_eq!(page.total_bytes, expected.len() as u64);
        assert!(page.text.len() <= 1024 * 1024 + 3);
        joined.push_str(&page.text);
        pages += 1;
        let Some(next) = page.next_offset else { break };
        offset = next;
    }
    assert!(joined == expected, "reassembled output differs");
    assert!(pages >= 10);
    let tail = ledger
        .tool_output_slice(
            "conversation-a",
            "command-1",
            expected.len() as u64 - 65_536,
            65_536,
        )
        .unwrap();
    assert!(expected.ends_with(&tail.text));
    assert_eq!(tail.next_offset, None);
}

#[test]
fn a_completed_output_without_streamed_parts_is_its_final_text() {
    let (ledger, turn) = prepared();
    ledger
        .append_normalized_session_batch(&output(&turn, 1, "final é", false))
        .unwrap();
    let page = ledger
        .tool_output_slice("conversation-a", "command-1", 0, 1024)
        .unwrap();
    assert_eq!(
        (page.text.as_str(), page.total_bytes, page.next_offset),
        ("final é", 8, None)
    );
    let split = ledger
        .tool_output_slice("conversation-a", "command-1", 0, 7)
        .unwrap();
    assert_eq!(
        (split.text.as_str(), split.next_offset),
        ("final ", Some(6))
    );
}

#[test]
fn streamed_totals_count_only_partial_output_inside_the_range() {
    let (ledger, expected) = streamed(4);
    let totals = ledger
        .streamed_output_totals("conversation-a", 0, u64::MAX >> 1)
        .unwrap();
    assert_eq!(totals.get("command-1"), Some(&(expected.len() as u64)));
    assert!(
        ledger
            .streamed_output_totals("conversation-a", u64::MAX >> 2, u64::MAX >> 1)
            .unwrap()
            .is_empty()
    );
}
