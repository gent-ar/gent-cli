use std::collections::BTreeMap;

use gent_protocol::{AgentChatProjectionDelta, BOUNDED_OUTPUT_TAIL_BYTES};
use gent_types::{
    ConversationActivityFact, NormalizedProviderEvent, NormalizedSessionLifecycle,
    NormalizedTranscriptKind,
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
            self.omissions = Some(Self::omissions(totals(self.after, self.through)?));
        }
        Ok(deltas
            .into_iter()
            .filter_map(|delta| self.bound(delta))
            .collect())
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
            AgentChatProjectionDelta::Transcript { cursor, event }
                if cursor.value < self.through
                    && event.kind == NormalizedTranscriptKind::ToolActivity
                    && event.is_partial =>
            {
                None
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
            } if cursor.value < self.through => None,
            AgentChatProjectionDelta::Activity { cursor, mut fact }
                if cursor.value <= self.through =>
            {
                let ConversationActivityFact::ToolOutput {
                    tool_use_id,
                    text,
                    is_partial: true,
                    source_lifecycle_event_id: None,
                    ..
                } = fact.as_mut()
                else {
                    return Some(AgentChatProjectionDelta::Activity { cursor, fact });
                };
                let Some(omission) = self
                    .omissions
                    .as_mut()
                    .and_then(|omissions| omissions.get_mut(tool_use_id.as_str()))
                else {
                    return Some(AgentChatProjectionDelta::Activity { cursor, fact });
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
                    return Some(AgentChatProjectionDelta::Activity { cursor, fact });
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
