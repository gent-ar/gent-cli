use std::collections::BTreeMap;

use gent_protocol::{AgentChatProjectionDelta, BOUNDED_OUTPUT_TAIL_BYTES};
use gent_types::{
    ConversationActivityFact, NormalizedProviderEvent, NormalizedSessionLifecycle,
    NormalizedTranscriptEvent, NormalizedTranscriptKind,
};

pub(crate) struct BoundedOutput {
    after: u64,
    through: u64,
    seen: Option<u64>,
    omissions: Option<BTreeMap<String, Omission>>,
}

struct Omission {
    total: u64,
    skip: u64,
    dropped: u64,
    announced: bool,
}

impl BoundedOutput {
    pub(crate) fn new(after: u64, through: u64) -> Self {
        Self {
            after,
            through,
            seen: None,
            omissions: None,
        }
    }

    pub(crate) fn seen(&self) -> Option<u64> {
        self.seen
    }

    pub(crate) fn apply(
        &mut self,
        deltas: Vec<AgentChatProjectionDelta>,
        totals: impl FnOnce(u64, u64) -> Result<BTreeMap<String, u64>, String>,
    ) -> Result<Vec<AgentChatProjectionDelta>, String> {
        self.seen = deltas.last().map(cursor).or(self.seen);
        if self.omissions.is_none() {
            self.omissions = Some(if self.through > self.after {
                Self::omissions(totals(self.after, self.through)?)
            } else {
                BTreeMap::new()
            });
        }
        let bounded: Vec<_> = deltas
            .into_iter()
            .filter_map(|delta| self.bound(delta))
            .collect();
        let mut delivered = Vec::with_capacity(bounded.len());
        let mut owed: Option<AgentChatProjectionDelta> = None;
        for delta in bounded {
            match (owed.take(), delta) {
                (
                    Some(AgentChatProjectionDelta::Transcript { event, .. }),
                    AgentChatProjectionDelta::Activity { cursor, fact, .. },
                ) => delivered.push(AgentChatProjectionDelta::Activity {
                    cursor,
                    fact,
                    transcript_cursor: Some(event.cursor),
                }),
                (previous, delta) => {
                    delivered.extend(previous);
                    if self.is_live_copy(&delta) {
                        owed = Some(delta);
                    } else {
                        delivered.push(delta);
                    }
                }
            }
        }
        delivered.extend(owed);
        Ok(delivered)
    }

    fn is_live_copy(&self, delta: &AgentChatProjectionDelta) -> bool {
        matches!(delta, AgentChatProjectionDelta::Transcript { cursor, event }
            if cursor.value > self.through && is_output_copy(event))
    }

    fn omissions(totals: BTreeMap<String, u64>) -> BTreeMap<String, Omission> {
        totals
            .into_iter()
            .filter(|(_, total)| *total > BOUNDED_OUTPUT_TAIL_BYTES)
            .map(|(tool, total)| {
                let omission = Omission {
                    total,
                    skip: total - BOUNDED_OUTPUT_TAIL_BYTES,
                    dropped: 0,
                    announced: false,
                };
                (tool, omission)
            })
            .collect()
    }

    fn bound(&mut self, delta: AgentChatProjectionDelta) -> Option<AgentChatProjectionDelta> {
        match delta {
            AgentChatProjectionDelta::Transcript { cursor, mut event }
                if cursor.value != self.through && is_output_copy(&event) =>
            {
                if cursor.value < self.through {
                    return None;
                }
                event.text.clear();
                Some(AgentChatProjectionDelta::Transcript { cursor, event })
            }
            AgentChatProjectionDelta::Lifecycle {
                cursor,
                lifecycle:
                    NormalizedSessionLifecycle::Event {
                        event:
                            NormalizedProviderEvent::ToolOutputDelta {
                                is_partial: true, ..
                            },
                    },
            } if cursor.value != self.through => None,
            AgentChatProjectionDelta::Activity {
                cursor,
                mut fact,
                transcript_cursor,
            } if cursor.value <= self.through => {
                let ConversationActivityFact::ToolOutput {
                    tool_use_id,
                    text,
                    is_partial: true,
                    source_lifecycle_event_id: None,
                    ..
                } = fact.as_mut()
                else {
                    return Some(AgentChatProjectionDelta::Activity {
                        cursor,
                        fact,
                        transcript_cursor,
                    });
                };
                let Some(omission) = self
                    .omissions
                    .as_mut()
                    .and_then(|omissions| omissions.get_mut(tool_use_id.as_str()))
                else {
                    return Some(AgentChatProjectionDelta::Activity {
                        cursor,
                        fact,
                        transcript_cursor,
                    });
                };
                let len = text.len() as u64;
                if omission.skip >= len {
                    omission.skip -= len;
                    omission.dropped += len;
                    return None;
                }
                let mut cut = usize::try_from(omission.skip).unwrap_or(text.len());
                while !text.is_char_boundary(cut) {
                    cut += 1;
                }
                text.drain(..cut);
                omission.dropped += cut as u64;
                omission.skip = 0;
                if omission.announced {
                    return Some(AgentChatProjectionDelta::Activity {
                        cursor,
                        fact,
                        transcript_cursor,
                    });
                }
                omission.announced = true;
                Some(AgentChatProjectionDelta::ToolOutputTail {
                    cursor,
                    fact,
                    total_bytes: omission.total,
                    omitted_bytes: omission.dropped,
                })
            }
            delta => Some(delta),
        }
    }
}

fn is_output_copy(event: &NormalizedTranscriptEvent) -> bool {
    event.kind == NormalizedTranscriptKind::ToolActivity && event.is_partial
}

pub(crate) fn cursor(delta: &AgentChatProjectionDelta) -> u64 {
    match delta {
        AgentChatProjectionDelta::Transcript { cursor, .. }
        | AgentChatProjectionDelta::Activity { cursor, .. }
        | AgentChatProjectionDelta::Lifecycle { cursor, .. }
        | AgentChatProjectionDelta::Catalog { cursor, .. }
        | AgentChatProjectionDelta::Summary { cursor, .. }
        | AgentChatProjectionDelta::UnreadableRecord { cursor, .. }
        | AgentChatProjectionDelta::ToolOutputTail { cursor, .. } => cursor.value,
    }
}

#[cfg(test)]
#[path = "agent_chat_projection_bounded_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "agent_chat_projection_live_output_tests.rs"]
mod live_output_tests;
