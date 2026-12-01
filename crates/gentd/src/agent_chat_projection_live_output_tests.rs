use std::collections::BTreeMap;

use gent_protocol::{AgentChatProjectionDelta, AgentChatProjectionFrame, ProjectionCursor};
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, HostEpoch, NormalizedProviderEvent,
    NormalizedSessionLifecycle, NormalizedTranscriptEvent, NormalizedTranscriptKind,
};

use super::BoundedOutput;
use super::tests::{carrying, output};

const CONVERSATION: &str = "0b6f3c52-8d4e-4f7a-9a51-3f2d7c1e9b40";
const RUN: &str = "5c1d9e8a-2b47-4c3f-8e61-7a0f4d2b9c15";
const TURN: &str = "e7a24b90-6c13-4d58-b2f7-91c0e3a6d482";
const TOOL: &str = "toolu_01HXq7Zr3mKcV9wT2bYpLs4N";
const TRANSCRIPT_BASE: u64 = 5_000;

fn chunk(value: u64, text: &str) -> Vec<AgentChatProjectionDelta> {
    vec![
        AgentChatProjectionDelta::Lifecycle {
            cursor: ProjectionCursor { value },
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ToolOutputDelta {
                    tool_use_id: TOOL.into(),
                    text: text.into(),
                    is_partial: true,
                },
            },
        },
        AgentChatProjectionDelta::Transcript {
            cursor: ProjectionCursor { value: value + 1 },
            event: Box::new(NormalizedTranscriptEvent {
                cursor: TRANSCRIPT_BASE + value,
                event_id: format!("{RUN}:tool-output:{value}"),
                turn_id: TURN.into(),
                run_id: RUN.into(),
                kind: NormalizedTranscriptKind::ToolActivity,
                text: text.into(),
                is_partial: true,
                origin: None,
                attachments: Vec::new(),
                failure_code: None,
                resets_at: None,
                recorded_at_unix_ms: Some(1_764_000_000_000 + value),
            }),
        },
        AgentChatProjectionDelta::Activity {
            cursor: ProjectionCursor { value: value + 2 },
            fact: Box::new(ConversationActivityFact::ToolOutput {
                scope: ConversationActivityScope {
                    conversation_id: CONVERSATION.into(),
                    run_id: RUN.into(),
                    turn_id: TURN.into(),
                    host_epoch: HostEpoch(1),
                    cursor: 9_000 + value,
                },
                tool_use_id: TOOL.into(),
                text: text.into(),
                is_partial: true,
                source_lifecycle_event_id: None,
            }),
            transcript_cursor: None,
        },
    ]
}

fn live(
    bounded: &mut BoundedOutput,
    read: Vec<AgentChatProjectionDelta>,
) -> Vec<AgentChatProjectionDelta> {
    bounded
        .apply(read, |_, _| {
            Err("a live follow reads no output totals".into())
        })
        .unwrap()
}

fn wire_bytes(deltas: &[AgentChatProjectionDelta]) -> usize {
    deltas
        .iter()
        .map(|delta| {
            serde_json::to_vec(&AgentChatProjectionFrame::Delta {
                request_id: "follow-7f3a9c21".into(),
                delta: delta.clone(),
            })
            .unwrap()
            .len()
        })
        .sum()
}

fn transcript_cursors(deltas: &[AgentChatProjectionDelta]) -> Vec<u64> {
    deltas
        .iter()
        .filter_map(|delta| match delta {
            AgentChatProjectionDelta::Transcript { event, .. } => Some(event.cursor),
            AgentChatProjectionDelta::Activity {
                transcript_cursor, ..
            } => *transcript_cursor,
            _ => None,
        })
        .collect()
}

fn projection_cursors(deltas: &[AgentChatProjectionDelta]) -> Vec<u64> {
    deltas.iter().map(super::cursor).collect()
}

#[test]
fn each_live_chunk_reaches_an_opted_in_follower_as_one_frame_instead_of_three() {
    for size in [64, 1024, 8192] {
        let text = "y".repeat(size);
        let mut bounded = BoundedOutput::new(100, 100);
        for index in 0..50 {
            let value = 101 + index * 3;
            let full = chunk(value, &text);
            let lean = live(&mut bounded, full.clone());
            assert_eq!(
                lean,
                vec![carrying(TRANSCRIPT_BASE + value, full[2].clone())]
            );
            let (before, after) = (wire_bytes(&full), wire_bytes(&lean));
            assert!(after + 2 * size < before, "{size}: {before} -> {after}");
            if index == 0 {
                println!(
                    "live chunk of {size} B: {} frames {before} B -> {} frame {after} B",
                    full.len(),
                    lean.len()
                );
            }
        }
    }
}

#[test]
fn transcript_cursors_survive_every_read_split_and_projection_cursors_keep_increasing() {
    let mut full = Vec::new();
    for index in 0..6 {
        full.extend(chunk(1 + index * 3, "part"));
    }
    let Some(AgentChatProjectionDelta::Transcript { cursor, mut event }) =
        chunk(18, "a reply").into_iter().nth(1)
    else {
        panic!("a chunk carries its transcript copy second");
    };
    event.kind = NormalizedTranscriptKind::AssistantMessage;
    event.is_partial = false;
    full.push(AgentChatProjectionDelta::Transcript { cursor, event });
    full.extend(chunk(20, "tail"));
    for read_size in 1..=full.len() {
        let mut bounded = BoundedOutput::new(0, 0);
        let lean: Vec<_> = full
            .chunks(read_size)
            .flat_map(|read| live(&mut bounded, read.to_vec()))
            .collect();
        assert_eq!(transcript_cursors(&lean), transcript_cursors(&full));
        let cursors = projection_cursors(&lean);
        assert!(
            cursors.windows(2).all(|pair| pair[0] < pair[1]),
            "{cursors:?}"
        );
        assert!(lean.iter().all(|delta| match delta {
            AgentChatProjectionDelta::Lifecycle { .. } => false,
            AgentChatProjectionDelta::Transcript { event, .. } =>
                event.kind != NormalizedTranscriptKind::ToolActivity || event.text.is_empty(),
            _ => true,
        }));
    }
}

#[test]
fn a_turn_that_ends_on_streamed_output_still_reaches_its_terminal_transcript_cursor() {
    let last = chunk(4, "last part");
    let terminal_transcript_cursor = TRANSCRIPT_BASE + 4;
    let settled = output(7, "done");
    let mut bounded = BoundedOutput::new(0, 0);
    let mut lean = live(&mut bounded, last[..2].to_vec());
    assert_eq!(transcript_cursors(&lean), [terminal_transcript_cursor]);
    let AgentChatProjectionDelta::Transcript { event, .. } = &lean[0] else {
        panic!("a copy with nothing behind it in its read arrives as itself: {lean:?}");
    };
    assert!(event.text.is_empty());
    lean.extend(live(&mut bounded, vec![last[2].clone(), settled.clone()]));
    assert_eq!(lean[1..], [last[2].clone(), settled.clone()]);
    let mut followed = chunk(4, "last part");
    followed.push(settled);
    let lean = live(&mut BoundedOutput::new(0, 0), followed);
    assert_eq!(transcript_cursors(&lean), [terminal_transcript_cursor]);
    assert_eq!(lean.len(), 2);
}

#[test]
fn a_restore_keeps_its_shape_through_the_bounded_cursor_and_turns_lean_after_it() {
    let mut bounded = BoundedOutput::new(0, 11);
    let mut read = chunk(10, "at restore");
    read.extend(chunk(13, "live"));
    let delivered = bounded
        .apply(read.clone(), |_, _| Ok(BTreeMap::new()))
        .unwrap();
    assert_eq!(
        delivered,
        vec![
            read[1].clone(),
            read[2].clone(),
            carrying(TRANSCRIPT_BASE + 13, read[5].clone()),
        ]
    );
}
