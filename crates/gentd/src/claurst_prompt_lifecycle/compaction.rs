use std::sync::Arc;

use crate::ordinary_lifecycle_host::DriveFailure;
use gent_drivers::conversation_context_input::{
    ConversationContextInputError, HistoryWindow, MAX_FRESH_CONTEXT_INPUT_BYTES,
    render_fresh_conversation_input,
};
use gent_drivers::conversation_context_summary::{
    MAX_SUMMARY_REQUESTS, SUMMARY_ITEM_OVERHEAD_BYTES, summary_chunk_bytes,
};
use gent_ports::{ClaurstSourceId, ClaurstStartRequest, PrivateClaurstBridge};
use gent_runtime::{ContextCompactionBudget, ContextCompactionDecision};
use gent_types::{
    AgentChatPromptSaved, AgentChatRunContext, ContextCompactionFact, ContextCompactionPlan,
    ContextCompactionTrigger, DurableTurnPhase,
};
use tokio::sync::oneshot::{self, error::TryRecvError};

#[path = "compaction_summary.rs"]
mod summary;
use tokio::task::JoinHandle;

use super::{ActivePrompt, ClaurstLifecycleLedger, ClaurstPromptLifecycle, display};
use crate::claurst_runtime_factory::{
    ClaurstRuntimeFactory, ContextSummarizer, LocalContextWindow,
};

const TAIL_ENTRIES: usize = 64;
const TAIL_TRANSCRIPT_ITEMS: usize = 100;
const SOURCE_ITEM_BYTES: usize = 4 * 1024;

#[derive(Debug)]
pub(super) enum Work {
    Launching(super::launch::Launching),
    Provider,
    Compacting(Compaction),
}

#[derive(Debug)]
pub(super) struct Compaction {
    task: JoinHandle<()>,
    summary: oneshot::Receiver<ContextCompactionFact>,
    request: Option<Box<ClaurstStartRequest>>,
    interrupted: bool,
}

pub(super) enum Admission {
    Reject(String, Option<gent_types::AgentChatFailureCode>),
    Prompt {
        fallback: bool,
    },
    Compact {
        plan: Box<ContextCompactionPlan>,
        then_start: bool,
    },
}

impl<L, B, F> ClaurstPromptLifecycle<L, B, F>
where
    L: ClaurstLifecycleLedger,
    B: PrivateClaurstBridge,
    F: ClaurstRuntimeFactory,
{
    pub(super) fn admission(
        &self,
        saved: &AgentChatPromptSaved,
        boundary: &AgentChatRunContext,
        request: &ClaurstStartRequest,
        without_attachments: bool,
        summarizer: Option<&Arc<dyn ContextSummarizer>>,
    ) -> Result<Admission, DriveFailure> {
        let window = summarizer.map(|summarizer| summarizer.window());
        let message = (
            saved.message.message_id.as_str(),
            saved.message.turn_id.as_str(),
        );
        if without_attachments
            && gent_types::slash_command(&saved.message.text) == Some(("compact", ""))
        {
            let decision = self
                .artifacts
                .plan_run_compaction(
                    boundary,
                    message,
                    ContextCompactionTrigger::Command,
                    budget(window.unwrap_or(LocalContextWindow {
                        history_input_bytes: MAX_FRESH_CONTEXT_INPUT_BYTES,
                        summary_input_bytes: MAX_FRESH_CONTEXT_INPUT_BYTES,
                    })),
                )
                .map_err(DriveFailure::from)?;
            return match decision {
                ContextCompactionDecision::Plan(plan) => Ok(Admission::Compact {
                    plan,
                    then_start: false,
                }),
                ContextCompactionDecision::NothingToCover
                | ContextCompactionDecision::BackingOff => Ok(Admission::Reject(
                    "this conversation has no earlier history to compact".into(),
                    None,
                )),
            };
        }
        let rendered = render_fresh_conversation_input(
            &request.context,
            &request.prompt,
            window.map_or(MAX_FRESH_CONTEXT_INPUT_BYTES, |window| {
                window.history_input_bytes
            }),
        );
        if matches!(rendered, Err(ConversationContextInputError::TooLarge)) {
            return Ok(Admission::Reject(
                "This message does not fit the local model's context window. Shorten it, or attach long text as a file.".into(),
                Some(gent_types::AgentChatFailureCode::ProviderContextLimit),
            ));
        }
        let Some(window) = window else {
            return Ok(Admission::Prompt { fallback: false });
        };
        let truncated = rendered.is_ok_and(|input| input.window() == HistoryWindow::Truncated);
        if !truncated {
            return Ok(Admission::Prompt { fallback: false });
        }
        match self
            .artifacts
            .plan_run_compaction(
                boundary,
                message,
                ContextCompactionTrigger::Budget,
                budget(window),
            )
            .map_err(DriveFailure::from)?
        {
            ContextCompactionDecision::Plan(plan) => Ok(Admission::Compact {
                plan,
                then_start: true,
            }),
            ContextCompactionDecision::NothingToCover | ContextCompactionDecision::BackingOff => {
                Ok(Admission::Prompt { fallback: true })
            }
        }
    }

    pub(super) async fn begin_compaction(
        &mut self,
        saved: AgentChatPromptSaved,
        source_id: ClaurstSourceId,
        plan: ContextCompactionPlan,
        request: Option<Box<ClaurstStartRequest>>,
        summarizer: Option<Arc<dyn ContextSummarizer>>,
    ) -> Result<bool, DriveFailure> {
        let message_id = saved.message.message_id.clone();
        if let Err(error) = self
            .dispatches
            .begin_launch(&message_id, &self.coordinator_id, self.host_epoch)
            .and_then(|()| {
                self.dispatches
                    .confirm_started(&message_id, &self.coordinator_id, self.host_epoch)
            })
        {
            if crate::public_driver_runtime::run_failure::storage_full(&error) {
                return Err(DriveFailure::StorageFull);
            }
            return Err(self
                .stop_failed_runtime(&saved, display(error))
                .await
                .into());
        }
        self.record_turn_started(&saved, &source_id)?;
        let (task, summary) = super::launch::signalled(summary::summarize(summarizer, plan));
        self.active.insert(
            source_id,
            ActivePrompt {
                saved,
                work: Work::Compacting(Compaction {
                    task,
                    summary,
                    request,
                    interrupted: false,
                }),
            },
        );
        Ok(true)
    }

    pub(super) fn interrupt_compaction(&mut self, run_id: &str) -> bool {
        self.active
            .values_mut()
            .any(|active| match &mut active.work {
                Work::Compacting(compaction) if active.saved.run_id.0 == run_id => {
                    compaction.task.abort();
                    compaction.interrupted = true;
                    true
                }
                _ => false,
            })
    }

    pub(super) async fn drain_compaction(
        &mut self,
        source_id: &ClaurstSourceId,
    ) -> Result<bool, DriveFailure> {
        let received = match self
            .active
            .get_mut(source_id)
            .map(|active| &mut active.work)
        {
            Some(Work::Compacting(compaction)) => compaction.summary.try_recv(),
            _ => return Ok(false),
        };
        if matches!(received, Err(TryRecvError::Empty)) {
            return Ok(false);
        }
        let Some(ActivePrompt {
            saved,
            work: Work::Compacting(compaction),
        }) = self.active.remove(source_id)
        else {
            return Err("finished Claurst compaction is no longer active".into());
        };
        let result = self
            .finish_compaction(&saved, source_id, compaction, received)
            .await;
        if matches!(result, Err(DriveFailure::StorageFull)) {
            self.storage_blocked = Some(saved);
        }
        result
    }

    async fn finish_compaction(
        &mut self,
        saved: &AgentChatPromptSaved,
        source_id: &ClaurstSourceId,
        compaction: Compaction,
        received: Result<ContextCompactionFact, TryRecvError>,
    ) -> Result<bool, DriveFailure> {
        let fact = match received {
            Ok(fact) if !compaction.interrupted => fact,
            _ => {
                self.settle(saved, DurableTurnPhase::Interrupted)?;
                return Ok(true);
            }
        };
        self.ledger
            .record_context_compaction(&fact, self.host_epoch)
            .map_err(DriveFailure::from)?;
        let Some(mut request) = compaction.request else {
            return match fact {
                ContextCompactionFact::Compacted { .. } => {
                    self.settle(saved, DurableTurnPhase::Completed)?;
                    self.runtime
                        .after_prompt_settled(&saved.message.conversation_id)
                        .await
                        .map(|()| true)
                        .map_err(DriveFailure::from)
                }
                ContextCompactionFact::Failed { .. } => {
                    self.settle(saved, DurableTurnPhase::Failed).map(|()| true)
                }
            };
        };
        request.context = self.prompt_context(saved)?.0;
        if let Err(error) = self.ingress.start(*request, self.host_epoch).await {
            if crate::public_driver_runtime::run_failure::storage_full(&error) {
                return Err(DriveFailure::StorageFull);
            }
            let error = display(error);
            let failure = self.stop_failed_runtime(saved, error.clone()).await;
            self.record_notice(
                saved,
                &format!(
                    "{}claurst-start-failed",
                    gent_types::AgentChatFailureCode::ProviderFailed.event_prefix()
                ),
                format!("Claurst could not start: {error}"),
            )?;
            self.settle(saved, DurableTurnPhase::Failed)?;
            eprintln!("Claurst prompt could not start after compaction: {failure}");
            return Ok(true);
        }
        self.active.insert(
            source_id.clone(),
            ActivePrompt {
                saved: saved.clone(),
                work: Work::Provider,
            },
        );
        Ok(true)
    }

    fn settle(
        &self,
        saved: &AgentChatPromptSaved,
        phase: DurableTurnPhase,
    ) -> Result<(), DriveFailure> {
        self.dispatches
            .settle_terminal(
                &saved.message.message_id,
                &self.coordinator_id,
                self.host_epoch,
                phase,
            )
            .map_err(DriveFailure::from)
    }
}

fn budget(window: LocalContextWindow) -> ContextCompactionBudget {
    let chunk = summary_chunk_bytes(window.summary_input_bytes);
    ContextCompactionBudget {
        tail_bytes: window.history_input_bytes * 2 / 5,
        tail_entries: TAIL_ENTRIES,
        tail_transcript_items: TAIL_TRANSCRIPT_ITEMS,
        source_bytes: MAX_SUMMARY_REQUESTS
            * chunk.saturating_sub(SOURCE_ITEM_BYTES + SUMMARY_ITEM_OVERHEAD_BYTES),
        item_bytes: SOURCE_ITEM_BYTES,
    }
}
