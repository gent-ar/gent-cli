use gent_ports::{AgentChatProjectionLedger, NormalizedSessionBatchLedger, TranscriptLedger};
use gent_types::{
    AgentChatConversationId, ConversationActivityFact, ConversationActivityScope, HostEpoch,
    NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend, NormalizedTranscriptKind,
};

use crate::sqlite::{
    SqliteLedger,
    normalized_session_ledger_tests::{batch, output, prepare},
};

const STORED: [&str; 5] = [
    "events",
    "run_lifecycle_facts",
    "normalized_session_batches",
    "agent_chat_transcript_events",
    "agent_chat_projection_events",
];

fn rows(ledger: &SqliteLedger) -> Vec<u64> {
    let connection = ledger.lock().unwrap();
    STORED
        .iter()
        .map(|table| {
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        })
        .collect()
}

fn added(before: &[u64], after: &[u64]) -> Vec<u64> {
    before.iter().zip(after).map(|(b, a)| a - b).collect()
}

fn conversation() -> AgentChatConversationId {
    AgentChatConversationId("conversation-a".into())
}

fn streamed_text(ledger: &SqliteLedger) -> (String, Vec<bool>) {
    let tail = ledger
        .agent_chat_projection_tail(&conversation(), 100, 1)
        .unwrap();
    let replies = tail
        .transcript
        .iter()
        .filter(|event| event.payload["kind"] == "assistantMessage")
        .collect::<Vec<_>>();
    (
        replies
            .iter()
            .map(|event| event.payload["text"].as_str().unwrap().to_owned())
            .collect(),
        replies
            .iter()
            .map(|event| event.payload["isPartial"] == 1)
            .collect(),
    )
}

fn tool_input(turn_id: &str, index: usize) -> NormalizedSessionBatch {
    NormalizedSessionBatch {
        lifecycle_event_id: format!("tool-input-{index}"),
        lifecycle: NormalizedSessionLifecycle::Event {
            event: NormalizedProviderEvent::ToolInputDelta {
                block_index: 1,
                partial_json: format!("{{\"command\": \"{index}"),
            },
        },
        transcript: None,
        activity_event_id: None,
        activity: None,
        ..batch(turn_id.into())
    }
}

fn final_reply(turn_id: &str, text: &str) -> NormalizedSessionBatch {
    NormalizedSessionBatch {
        lifecycle_event_id: "lifecycle-final".into(),
        lifecycle: NormalizedSessionLifecycle::Event {
            event: NormalizedProviderEvent::Output {
                text: text.into(),
                is_partial: false,
            },
        },
        transcript: Some(NormalizedTranscriptAppend {
            event_id: "transcript-final".into(),
            turn_id: turn_id.into(),
            run_id: "run-a".into(),
            kind: NormalizedTranscriptKind::AssistantMessage,
            text: text.into(),
            is_partial: false,
        }),
        activity_event_id: None,
        activity: None,
        ..batch(turn_id.into())
    }
}

fn tool_output(turn_id: &str, index: usize, is_partial: bool) -> NormalizedSessionBatch {
    let text = if is_partial {
        format!("line-{index}\n")
    } else {
        "complete".into()
    };
    NormalizedSessionBatch {
        lifecycle_event_id: format!("output-lifecycle-{index}"),
        lifecycle: NormalizedSessionLifecycle::Event {
            event: NormalizedProviderEvent::ToolOutputDelta {
                tool_use_id: "tool-a".into(),
                text: text.clone(),
                is_partial,
            },
        },
        transcript: Some(NormalizedTranscriptAppend {
            event_id: format!("output-transcript-{index}"),
            turn_id: turn_id.into(),
            run_id: "run-a".into(),
            kind: NormalizedTranscriptKind::ToolActivity,
            text: text.clone(),
            is_partial,
        }),
        activity_event_id: Some(format!("output-activity-{index}")),
        activity: Some(ConversationActivityFact::ToolOutput {
            scope: ConversationActivityScope {
                conversation_id: "conversation-a".into(),
                run_id: "run-a".into(),
                turn_id: turn_id.into(),
                host_epoch: HostEpoch(1),
                cursor: 0,
            },
            tool_use_id: "tool-a".into(),
            text,
            is_partial,
            source_lifecycle_event_id: None,
        }),
        ..batch(turn_id.into())
    }
}

#[test]
fn a_streamed_reply_stores_its_fragments_once_and_keeps_only_the_final() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    let before = rows(&ledger);
    let fragments = (0..50)
        .flat_map(|index| [output(&turn_id, index), tool_input(&turn_id, index)])
        .collect::<Vec<_>>();
    ledger
        .append_normalized_session_batches(&fragments)
        .unwrap();
    let streamed = (0..50)
        .map(|index| "token-".to_owned() + &index.to_string())
        .collect::<String>();

    assert_eq!(added(&before, &rows(&ledger)), [0, 0, 0, 50, 50]);
    assert_eq!(streamed_text(&ledger), (streamed.clone(), vec![true; 50]));

    ledger
        .append_normalized_session_batch(&final_reply(&turn_id, &streamed))
        .unwrap();

    assert_eq!(added(&before, &rows(&ledger)), [1, 1, 1, 1, 2]);
    assert_eq!(streamed_text(&ledger), (streamed, vec![false]));
}

#[test]
fn streamed_tool_output_keeps_every_chunk_as_activity_without_lifecycle_copies() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    let before = rows(&ledger);
    let chunks = (0..20)
        .map(|index| tool_output(&turn_id, index, true))
        .collect::<Vec<_>>();
    ledger.append_normalized_session_batches(&chunks).unwrap();
    let streamed = (0..20)
        .map(|index| "line-".to_owned() + &index.to_string() + "\n")
        .collect::<String>();

    assert_eq!(added(&before, &rows(&ledger)), [20, 0, 0, 20, 40]);
    ledger
        .append_normalized_session_batch(&tool_output(&turn_id, 20, false))
        .unwrap();

    assert_eq!(added(&before, &rows(&ledger)), [22, 1, 1, 1, 23]);
    let slice = ledger
        .tool_output_slice("conversation-a", "tool-a", 0, 4096)
        .unwrap();
    assert_eq!(slice.text, streamed);
    let page = ledger
        .normalized_transcript_page(&conversation(), 0, 100)
        .unwrap();
    assert_eq!(
        page.events
            .iter()
            .filter(|event| event.kind == NormalizedTranscriptKind::ToolActivity)
            .map(|event| (event.text.as_str(), event.is_partial))
            .collect::<Vec<_>>(),
        [("complete", false)]
    );
}

#[test]
fn a_retried_fragment_returns_its_cursors_and_a_changed_one_conflicts() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    let chunk = tool_output(&turn_id, 0, true);
    let first = ledger.append_normalized_session_batch(&chunk).unwrap();

    assert_eq!(
        ledger.append_normalized_session_batch(&chunk).unwrap(),
        first
    );
    let mut changed = chunk;
    changed.transcript.as_mut().unwrap().text = "changed".into();
    assert!(ledger.append_normalized_session_batch(&changed).is_err());
}

#[test]
fn a_full_disk_keeps_none_of_the_fragments_of_one_batch() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    let before = rows(&ledger);
    let connection = ledger.lock().unwrap();
    let pages: u64 = connection
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    connection
        .execute_batch(&format!("PRAGMA max_page_count = {}", pages + 8))
        .unwrap();
    drop(connection);
    let fragments = (0..50)
        .map(|index| {
            let mut fragment = output(&turn_id, index);
            fragment.transcript.as_mut().unwrap().text = "x".repeat(10_000);
            fragment
        })
        .collect::<Vec<_>>();

    let error = ledger
        .append_normalized_session_batches(&fragments)
        .unwrap_err();

    assert!(error.is_storage_full(), "{error}");
    assert_eq!(rows(&ledger), before);
}

#[test]
fn only_a_streamed_piece_leaves_its_disk_write_to_the_next_commit() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    ledger
        .lock()
        .unwrap()
        .execute_batch("CREATE TEMP TABLE levels (level INTEGER); CREATE TEMP TRIGGER recorded AFTER INSERT ON agent_chat_transcript_events BEGIN INSERT INTO levels SELECT synchronous FROM pragma_synchronous; END;")
        .unwrap();
    ledger
        .append_normalized_session_batches(&[output(&turn_id, 0)])
        .unwrap();
    ledger
        .append_normalized_session_batches(&[final_reply(&turn_id, "done")])
        .unwrap();
    let levels = ledger
        .lock()
        .unwrap()
        .prepare("SELECT level FROM levels")
        .unwrap()
        .query_map([], |row| row.get::<_, u8>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(levels, [1, 2]);
}
