use gent_protocol::{AgentChatProjectionDelta, ProjectionCursor};
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, HostEpoch, NormalizedProviderEvent,
    NormalizedSessionLifecycle, NormalizedTranscriptEvent, NormalizedTranscriptKind,
};

use super::{MAX_COALESCED_TEXT_BYTES, coalesce_streamed_output, cursor};

fn scope(turn: &str, cursor: u64) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: "conversation".into(),
        run_id: "run".into(),
        turn_id: turn.into(),
        host_epoch: HostEpoch(1),
        cursor,
    }
}

fn output(
    value: u64,
    turn: &str,
    tool: &str,
    text: &str,
    is_partial: bool,
) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Activity {
        cursor: ProjectionCursor { value },
        fact: Box::new(ConversationActivityFact::ToolOutput {
            scope: scope(turn, value * 10),
            tool_use_id: tool.into(),
            text: text.into(),
            is_partial,
            source_lifecycle_event_id: None,
        }),
        transcript_cursor: None,
    }
}

fn streamed(value: u64, turn: &str, text: &str, is_partial: bool) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Transcript {
        cursor: ProjectionCursor { value },
        event: Box::new(NormalizedTranscriptEvent {
            cursor: value,
            event_id: format!("event-{value}"),
            turn_id: turn.into(),
            run_id: "run".into(),
            kind: NormalizedTranscriptKind::ToolActivity,
            text: text.into(),
            is_partial,
            origin: None,
            attachments: Vec::new(),
            failure_code: None,
            resets_at: None,
            recorded_at_unix_ms: Some(value),
        }),
    }
}

fn raw(value: u64, tool: &str, text: &str, is_partial: bool) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Lifecycle {
        cursor: ProjectionCursor { value },
        lifecycle: NormalizedSessionLifecycle::Event {
            event: NormalizedProviderEvent::ToolOutputDelta {
                tool_use_id: tool.into(),
                text: text.into(),
                is_partial,
            },
        },
    }
}

fn started(value: u64) -> AgentChatProjectionDelta {
    AgentChatProjectionDelta::Activity {
        cursor: ProjectionCursor { value },
        fact: Box::new(ConversationActivityFact::TurnStarted {
            scope: scope("turn", value * 10),
        }),
        transcript_cursor: None,
    }
}

fn texts(deltas: &[AgentChatProjectionDelta]) -> Vec<(u64, String)> {
    deltas
        .iter()
        .map(|delta| {
            let text = match delta {
                AgentChatProjectionDelta::Transcript { event, .. } => format!("t:{}", event.text),
                AgentChatProjectionDelta::Activity { fact, .. } => match fact.as_ref() {
                    ConversationActivityFact::ToolOutput {
                        text, is_partial, ..
                    } => format!("a:{text}:{is_partial}"),
                    other => format!("{other:?}").chars().take(11).collect(),
                },
                AgentChatProjectionDelta::Lifecycle {
                    lifecycle:
                        NormalizedSessionLifecycle::Event {
                            event: NormalizedProviderEvent::ToolOutputDelta { text, .. },
                        },
                    ..
                } => format!("l:{text}"),
                other => format!("{other:?}"),
            };
            (cursor(delta), text)
        })
        .collect()
}

#[test]
fn streamed_partials_of_one_command_reach_a_client_as_one_delta_of_each_kind() {
    let deltas = vec![
        started(1),
        raw(2, "tool", "a", true),
        streamed(3, "turn", "a", true),
        output(4, "turn", "tool", "a", true),
        raw(5, "tool", "b", true),
        streamed(6, "turn", "b", true),
        output(7, "turn", "tool", "b", true),
        raw(8, "tool", "c", true),
        streamed(9, "turn", "c", true),
        output(10, "turn", "tool", "c", true),
        raw(11, "tool", "final", false),
        output(12, "turn", "tool", "final", false),
        started(13),
    ];
    let coalesced = coalesce_streamed_output(deltas);
    assert_eq!(
        texts(&coalesced),
        vec![
            (1, "TurnStarted".into()),
            (8, "l:abc".into()),
            (9, "t:abc".into()),
            (10, "a:abc:true".into()),
            (11, "l:final".into()),
            (12, "a:final:false".into()),
            (13, "TurnStarted".into()),
        ]
    );
    let AgentChatProjectionDelta::Activity { fact, .. } = &coalesced[3] else {
        panic!("expected the merged output");
    };
    assert_eq!(fact.scope().cursor, 100);
    let AgentChatProjectionDelta::Transcript { event, .. } = &coalesced[2] else {
        panic!("expected the merged transcript");
    };
    assert_eq!((event.cursor, event.event_id.as_str()), (9, "event-9"));
}

#[test]
fn outputs_of_different_commands_or_turns_stay_apart_and_cursors_stay_increasing() {
    let deltas = vec![
        output(1, "turn", "first", "1", true),
        output(2, "turn", "first", "2", true),
        streamed(3, "turn", "x", true),
        output(4, "turn", "second", "3", true),
        streamed(5, "other", "y", true),
        output(6, "other", "second", "4", true),
    ];
    let coalesced = coalesce_streamed_output(deltas);
    assert_eq!(
        texts(&coalesced),
        vec![
            (2, "a:12:true".into()),
            (3, "t:x".into()),
            (4, "a:3:true".into()),
            (5, "t:y".into()),
            (6, "a:4:true".into()),
        ]
    );
}

#[test]
fn a_coalesced_output_never_exceeds_the_byte_bound() {
    let half = "x".repeat(MAX_COALESCED_TEXT_BYTES / 2 + 1);
    let deltas = (1..=4)
        .map(|value| output(value, "turn", "tool", &half, true))
        .collect();
    let coalesced = coalesce_streamed_output(deltas);
    assert_eq!(coalesced.len(), 4);
    let small = (1..=8)
        .map(|value| output(value, "turn", "tool", "y", true))
        .collect();
    assert_eq!(
        texts(&coalesce_streamed_output(small)),
        vec![(8, "a:yyyyyyyy:true".into())]
    );
}
