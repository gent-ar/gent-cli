use gent_protocol::{AgentChatProjectionDelta, ProjectionCursor};
use gent_runtime::{TurnFollowRead, TurnFollowRequest, TurnFollowService};

use super::{RuntimeFacade, projection_reads, summary_with_mcp};
use crate::api::SummaryChanges;

const SUMMARY_BATCH: u16 = 100;

pub(in super::super) fn summary_changes(
    facade: &RuntimeFacade,
    after_cursor: u64,
) -> Result<SummaryChanges, String> {
    let reads = projection_reads(facade)?;
    let batch = facade
        .transcript_import_ledger
        .agent_chat_summary_changes(after_cursor, SUMMARY_BATCH)
        .map_err(|error| error.to_string())?;
    let more = batch.changes.len() == usize::from(SUMMARY_BATCH);
    let deltas = batch
        .changes
        .into_iter()
        .filter_map(|change| {
            let summary = reads.summary(&change.conversation_id).ok()?;
            Some(AgentChatProjectionDelta::Summary {
                cursor: ProjectionCursor {
                    value: change.cursor,
                },
                run_id: change.run_id?,
                summary: Box::new(summary_with_mcp(facade, summary)),
            })
        })
        .collect();
    Ok(SummaryChanges {
        through_cursor: batch.through_cursor,
        deltas,
        more,
    })
}

pub(in super::super) fn turn_follow(
    facade: &RuntimeFacade,
    request: &TurnFollowRequest,
) -> Result<TurnFollowRead, String> {
    let source = facade.turn_follow_source.as_ref().ok_or_else(|| {
        "agent-chat turn follow is unavailable while gentd is observer-disabled".to_owned()
    })?;
    TurnFollowService::read(source, request).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "runtime_facade_summary_changes_tests.rs"]
mod tests;
