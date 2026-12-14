use std::collections::{BTreeMap, VecDeque};

use gent_types::{
    ConversationContentEntry, INTERRUPTED_REPLY_EVENT_PREFIX, NormalizedTranscriptEvent,
    NormalizedTranscriptKind,
};
use serde::Serialize;

const ITEM_OVERHEAD_BYTES: usize = 256;

pub(crate) fn keep_newest<T>(retained: &mut VecDeque<T>, limit: usize) -> bool {
    let dropped = retained.len() > limit;
    while retained.len() > limit {
        retained.pop_front();
    }
    dropped
}

pub(crate) fn drop_oldest_until_within(
    entries: &mut VecDeque<ConversationContentEntry>,
    events: &mut VecDeque<NormalizedTranscriptEvent>,
    limit: usize,
) -> Result<bool, serde_json::Error> {
    let mut measured_entries = measure_items(entries.drain(..))?;
    let mut measured_events = measure_items(events.drain(..))?;
    // Each measured item includes a comma. The final item in each array needs none.
    let mut size = measured_entries.iter().map(|(_, size)| size).sum::<usize>()
        + measured_events.iter().map(|(_, size)| size).sum::<usize>();
    let mut dropped = false;
    while size
        - usize::from(!measured_entries.is_empty())
        - usize::from(!measured_events.is_empty())
        > limit
    {
        dropped = true;
        let imported = measured_events
            .front()
            .is_some_and(|(event, _)| event.event_id.starts_with("import:"));
        if imported || measured_entries.len() <= 1 && !measured_events.is_empty() {
            if let Some((_, event_size)) = measured_events.pop_front() {
                size -= event_size;
            }
        } else {
            size -= drop_oldest_turn(&mut measured_entries, &mut measured_events);
        }
    }
    entries.extend(measured_entries.into_iter().map(|(entry, _)| entry));
    events.extend(measured_events.into_iter().map(|(event, _)| event));
    Ok(dropped)
}

fn drop_oldest_turn(
    entries: &mut VecDeque<(ConversationContentEntry, usize)>,
    events: &mut VecDeque<(NormalizedTranscriptEvent, usize)>,
) -> usize {
    let (entry, mut removed) = entries.pop_front().expect("an over-budget turn remains");
    events.retain(|(event, size)| {
        let owned = event.turn_id == entry.turn_id;
        if owned {
            removed += size;
        }
        !owned
    });
    removed
}

fn measure_items<T: Serialize>(
    items: impl Iterator<Item = T>,
) -> serde_json::Result<VecDeque<(T, usize)>> {
    items
        .map(|item| {
            let size = json_len(&item)? + 1;
            Ok((item, size))
        })
        .collect()
}

pub(crate) fn json_len(value: &impl Serialize) -> serde_json::Result<usize> {
    serde_json::to_vec(value).map(|bytes| bytes.len())
}

pub(crate) const fn weight(text: &str) -> usize {
    text.len() + ITEM_OVERHEAD_BYTES
}

#[derive(Default)]
pub(crate) struct UnfinishedReplies(BTreeMap<String, NormalizedTranscriptEvent>);

impl UnfinishedReplies {
    pub(crate) fn observe(&mut self, event: &NormalizedTranscriptEvent) {
        if event.kind != NormalizedTranscriptKind::AssistantMessage {
            return;
        }
        if !event.is_partial {
            self.0.remove(&event.turn_id);
            return;
        }
        let reply =
            self.0
                .entry(event.turn_id.clone())
                .or_insert_with(|| NormalizedTranscriptEvent {
                    text: String::new(),
                    is_partial: false,
                    failure_code: None,
                    ..event.clone()
                });
        reply.text.push_str(&event.text);
        reply.cursor = event.cursor;
        reply.event_id = format!("{INTERRUPTED_REPLY_EVENT_PREFIX}{}", event.event_id);
    }

    pub(crate) fn into_interrupted(self) -> impl Iterator<Item = NormalizedTranscriptEvent> {
        self.0
            .into_values()
            .filter(|reply| !reply.text.trim().is_empty())
            .map(|mut reply| {
                reply.text =
                    gent_types::bounded_text(&reply.text, gent_types::MAX_TRANSCRIPT_TEXT_BYTES)
                        .into_owned();
                reply
            })
    }
}
