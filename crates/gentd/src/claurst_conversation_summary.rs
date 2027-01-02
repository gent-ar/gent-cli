use std::time::Duration;

use gent_drivers::conversation_context_summary::SummaryRequest;
use gent_ports::PortError;
use gent_runtime::{
    RuntimeError,
    conversation_summary::{ConversationSummaryRequest, WrittenSummaries},
    conversation_summary_scheduler::{CompletedTurn, ConversationSummaryScheduler},
};
use gent_store::SqliteLedger;
use gent_types::AgentChatProvider;

use crate::claurst_runtime_factory::ClaurstRuntimeFactory;

const INSTRUCTIONS: &str = "You write short JSON descriptions of chats.";
const MAX_TOKENS: u32 = 300;
const IDLE_CHECK: Duration = Duration::from_secs(1);
const PREEMPT_CHECK: Duration = Duration::from_millis(200);

pub(crate) async fn update<R: ClaurstRuntimeFactory>(
    ledger: &SqliteLedger,
    runtime: &R,
    turn: &CompletedTurn,
) -> Result<(), RuntimeError> {
    let scheduler = ConversationSummaryScheduler::new(ledger.clone());
    loop {
        let Some(request) = scheduler.due(turn)? else {
            return Ok(());
        };
        if busy(ledger)? {
            until_busy_is(ledger, false, IDLE_CHECK).await?;
            continue;
        }
        let written = tokio::select! {
            written = write(runtime, &request) => written,
            waited = until_busy_is(ledger, true, PREEMPT_CHECK) => {
                waited?;
                continue;
            }
        };
        return match written {
            Ok(written) => scheduler.settle(&request, written),
            Err(error) => {
                scheduler.settle(&request, request.simple())?;
                Err(error)
            }
        };
    }
}

async fn write<R: ClaurstRuntimeFactory>(
    runtime: &R,
    request: &ConversationSummaryRequest,
) -> Result<WrittenSummaries, RuntimeError> {
    let unavailable = |reason: &str| RuntimeError::Port(PortError::Unavailable(reason.into()));
    let model = runtime
        .context_summarizer(&request.conversation_id)
        .await
        .ok_or_else(|| unavailable("the local model is not loaded"))?;
    if !model.stops_when_dropped() {
        return Ok(request.simple());
    }
    let answer = model
        .summarize(SummaryRequest {
            instructions: INSTRUCTIONS,
            content: request.prompt.clone(),
            max_tokens: MAX_TOKENS,
        })
        .await
        .map_err(|_| unavailable("the local model gave no usable answer"))?;
    Ok(request.read(&answer.text)?)
}

async fn until_busy_is(
    ledger: &SqliteLedger,
    wanted: bool,
    check: Duration,
) -> Result<(), RuntimeError> {
    while busy(ledger)? != wanted {
        tokio::time::sleep(check).await;
    }
    Ok(())
}

fn busy(ledger: &SqliteLedger) -> Result<bool, RuntimeError> {
    Ok(ledger.provider_has_open_turn(AgentChatProvider::Claurst)?)
}

#[cfg(test)]
#[path = "claurst_conversation_summary_tests.rs"]
mod tests;
