use std::collections::BTreeMap;

use gent_protocol::{AgentChatProjectionDelta, BOUNDED_OUTPUT_TAIL_BYTES, ProjectionCursor};
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, HostEpoch, NormalizedProviderEvent,
    NormalizedSessionLifecycle, NormalizedTranscriptEvent, NormalizedTranscriptKind,
};

use super::BoundedOutput;

pub(super) fn output(value: u64, text: &str) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Activity {
        cursor: ProjectionCursor { value },
        fact: Box::new(ConversationActivityFact::ToolOutput {
            scope: ConversationActivityScope {
                conversation_id: "conversation".into(),
                run_id: "run".into(),
                turn_id: "turn".into(),
                host_epoch: HostEpoch(1),
                cursor: value,
            },
            tool_use_id: "command".into(),
            text: text.into(),
            is_partial: true,
            source_lifecycle_event_id: None,
        }),
        transcript_cursor: None,
    }
}

pub(super) fn copies(value: u64, text: &str) -> [AgentChatProjectionDelta; 2] {
    [
        AgentChatProjectionDelta::Lifecycle {
            cursor: ProjectionCursor { value },
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ToolOutputDelta {
                    tool_use_id: "command".into(),
                    text: text.into(),
                    is_partial: true,
                },
            },
        },
        AgentChatProjectionDelta::Transcript {
            cursor: ProjectionCursor { value: value + 1 },
            event: Box::new(NormalizedTranscriptEvent {
                cursor: value,
                event_id: format!("event-{value}"),
                turn_id: "turn".into(),
                run_id: "run".into(),
                kind: NormalizedTranscriptKind::ToolActivity,
                text: text.into(),
                is_partial: true,
                origin: None,
                attachments: Vec::new(),
                failure_code: None,
                resets_at: None,
                recorded_at_unix_ms: None,
            }),
        },
    ]
}

pub(super) fn stream(chunks: u64, chunk: &str) -> Vec<AgentChatProjectionDelta> {
    (0..chunks)
        .flat_map(|index| {
            let value = index * 3 + 1;
            let [lifecycle, transcript] = copies(value, chunk);
            [lifecycle, transcript, output(value + 2, chunk)]
        })
        .collect()
}

#[test]
fn a_restored_45_mb_command_delivers_only_its_last_64_kib_with_the_omitted_size() {
    let chunk = format!("{}é\n", "x".repeat(8188));
    let chunks = 5632;
    let total = chunk.len() as u64 * chunks;
    let deltas = stream(chunks, &chunk);
    let through = deltas.len() as u64 * 3;
    let mut bounded = BoundedOutput::new(0, through);
    let delivered = bounded
        .apply(deltas, |after, until| {
            assert_eq!((after, until), (0, through));
            Ok(BTreeMap::from([("command".into(), total)]))
        })
        .unwrap();
    let bytes = serde_json::to_vec(&delivered).unwrap().len();
    assert!(bytes < 100 * 1024, "{bytes}");
    let AgentChatProjectionDelta::ToolOutputTail {
        fact,
        total_bytes,
        omitted_bytes,
        ..
    } = &delivered[0]
    else {
        panic!("the first delivered output must announce the omission: {delivered:?}");
    };
    let ConversationActivityFact::ToolOutput { text, .. } = fact.as_ref() else {
        panic!("tail must carry the output fact");
    };
    let mut tail = text.clone();
    for delta in &delivered[1..] {
        let AgentChatProjectionDelta::Activity { fact, .. } = delta else {
            panic!("only output facts follow the tail: {delta:?}");
        };
        let ConversationActivityFact::ToolOutput { text, .. } = fact.as_ref() else {
            panic!("only output facts follow the tail");
        };
        tail.push_str(text);
    }
    assert_eq!(*total_bytes, total);
    assert_eq!(omitted_bytes + tail.len() as u64, total);
    assert!(tail.len() as u64 <= BOUNDED_OUTPUT_TAIL_BYTES);
    assert!(tail.len() as u64 > BOUNDED_OUTPUT_TAIL_BYTES - 4);
    let full = chunk.repeat(usize::try_from(chunks).unwrap());
    assert!(full.ends_with(&tail));
}

#[test]
fn output_after_the_restore_cursor_and_short_output_stay_whole() {
    let mut bounded = BoundedOutput::new(0, 10);
    let small = bounded
        .apply(vec![output(3, "twelve bytes")], |_, _| {
            Ok(BTreeMap::from([("command".into(), 12)]))
        })
        .unwrap();
    assert_eq!(small, vec![output(3, "twelve bytes")]);
    let [lifecycle, transcript] = copies(20, "after");
    let live = vec![lifecycle, transcript, output(22, "after")];
    let again = bounded
        .apply(live, |_, _| Err("totals load once".into()))
        .unwrap();
    assert_eq!(again, vec![carrying(20, output(22, "after"))]);
}

pub(super) fn carrying(
    transcript_cursor: u64,
    delta: AgentChatProjectionDelta,
) -> AgentChatProjectionDelta {
    let AgentChatProjectionDelta::Activity { cursor, fact, .. } = delta else {
        panic!("only an activity delta carries a transcript cursor");
    };
    AgentChatProjectionDelta::Activity {
        cursor,
        fact,
        transcript_cursor: Some(transcript_cursor),
    }
}
