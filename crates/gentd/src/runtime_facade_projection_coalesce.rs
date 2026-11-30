use gent_protocol::AgentChatProjectionDelta;
use gent_types::{
    ConversationActivityFact, NormalizedProviderEvent, NormalizedSessionLifecycle,
    NormalizedTranscriptKind,
};

pub(super) const MAX_COALESCED_TEXT_BYTES: usize = 1024 * 1024;

type Pending = [Option<AgentChatProjectionDelta>; 3];

pub(super) fn coalesce_streamed_output(
    deltas: Vec<AgentChatProjectionDelta>,
) -> Vec<AgentChatProjectionDelta> {
    let mut out = Vec::with_capacity(deltas.len());
    let mut pending: Pending = [None, None, None];
    for delta in deltas {
        let Some(slot) = streamed_slot(&delta) else {
            flush(&mut out, &mut pending);
            out.push(delta);
            continue;
        };
        if let Some(open) = pending[slot].as_mut() {
            if extend(open, &delta) {
                continue;
            }
            flush(&mut out, &mut pending);
        }
        pending[slot] = Some(delta);
    }
    flush(&mut out, &mut pending);
    out
}

fn flush(out: &mut Vec<AgentChatProjectionDelta>, pending: &mut Pending) {
    let mut settled: Vec<_> = pending.iter_mut().filter_map(Option::take).collect();
    settled.sort_by_key(cursor);
    out.extend(settled);
}

fn cursor(delta: &AgentChatProjectionDelta) -> u64 {
    match delta {
        AgentChatProjectionDelta::Transcript { cursor, .. }
        | AgentChatProjectionDelta::Activity { cursor, .. }
        | AgentChatProjectionDelta::Lifecycle { cursor, .. }
        | AgentChatProjectionDelta::Catalog { cursor, .. }
        | AgentChatProjectionDelta::Summary { cursor, .. }
        | AgentChatProjectionDelta::UnreadableRecord { cursor, .. } => cursor.value,
    }
}

fn streamed_slot(delta: &AgentChatProjectionDelta) -> Option<usize> {
    match delta {
        AgentChatProjectionDelta::Transcript { event, .. }
            if event.kind == NormalizedTranscriptKind::ToolActivity
                && event.is_partial
                && event.attachments.is_empty()
                && event.failure_code.is_none() =>
        {
            Some(0)
        }
        AgentChatProjectionDelta::Activity { fact, .. }
            if matches!(
                fact.as_ref(),
                ConversationActivityFact::ToolOutput {
                    is_partial: true,
                    source_lifecycle_event_id: None,
                    ..
                }
            ) =>
        {
            Some(1)
        }
        AgentChatProjectionDelta::Lifecycle {
            lifecycle:
                NormalizedSessionLifecycle::Event {
                    event:
                        NormalizedProviderEvent::ToolOutputDelta {
                            is_partial: true, ..
                        },
                },
            ..
        } => Some(2),
        _ => None,
    }
}

fn extend(pending: &mut AgentChatProjectionDelta, next: &AgentChatProjectionDelta) -> bool {
    match (pending, next) {
        (
            AgentChatProjectionDelta::Lifecycle {
                cursor,
                lifecycle:
                    NormalizedSessionLifecycle::Event {
                        event:
                            NormalizedProviderEvent::ToolOutputDelta {
                                tool_use_id, text, ..
                            },
                    },
            },
            AgentChatProjectionDelta::Lifecycle {
                cursor: next_cursor,
                lifecycle:
                    NormalizedSessionLifecycle::Event {
                        event:
                            NormalizedProviderEvent::ToolOutputDelta {
                                tool_use_id: next_tool,
                                text: next_text,
                                ..
                            },
                    },
            },
        ) if tool_use_id == next_tool && fits(text, next_text) => {
            text.push_str(next_text);
            cursor.clone_from(next_cursor);
            true
        }
        (
            AgentChatProjectionDelta::Transcript { cursor, event },
            AgentChatProjectionDelta::Transcript {
                cursor: next_cursor,
                event: next_event,
            },
        ) if event.turn_id == next_event.turn_id
            && event.run_id == next_event.run_id
            && fits(&event.text, &next_event.text) =>
        {
            let text = std::mem::take(&mut event.text) + &next_event.text;
            **event = (**next_event).clone();
            event.text = text;
            cursor.clone_from(next_cursor);
            true
        }
        (
            AgentChatProjectionDelta::Activity { cursor, fact },
            AgentChatProjectionDelta::Activity {
                cursor: next_cursor,
                fact: next_fact,
            },
        ) => match (fact.as_mut(), next_fact.as_ref()) {
            (
                ConversationActivityFact::ToolOutput {
                    scope,
                    tool_use_id,
                    text,
                    ..
                },
                ConversationActivityFact::ToolOutput {
                    scope: next_scope,
                    tool_use_id: next_tool,
                    text: next_text,
                    ..
                },
            ) if tool_use_id == next_tool
                && scope.conversation_id == next_scope.conversation_id
                && scope.run_id == next_scope.run_id
                && scope.turn_id == next_scope.turn_id
                && scope.host_epoch == next_scope.host_epoch
                && fits(text, next_text) =>
            {
                text.push_str(next_text);
                scope.cursor = next_scope.cursor;
                cursor.clone_from(next_cursor);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

fn fits(text: &str, next: &str) -> bool {
    text.len() + next.len() <= MAX_COALESCED_TEXT_BYTES
}

#[cfg(test)]
#[path = "runtime_facade_projection_coalesce_tests.rs"]
mod tests;
