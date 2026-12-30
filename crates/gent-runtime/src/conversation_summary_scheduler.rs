use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use gent_ports::{AgentChatReadLedger, ConversationArtifactLedger, ConversationSummaryRunner};
use gent_types::{ConversationArtifact, ReceiptId};

use crate::{AgentChatReadService, RuntimeError};

use super::{
    conversation_summary::{ConversationSummaryKind, scheduled_requests},
    conversation_summary_service::ConversationSummaryService,
};

const RECAP_RETRY_TURNS: usize = 3;

#[derive(Debug)]
pub struct SummaryFailure {
    pub kind: ConversationSummaryKind,
    pub error: RuntimeError,
}

#[derive(Debug)]
pub struct ConversationSummaryScheduler<L, R> {
    ledger: L,
    runner: R,
    failed_recaps: Mutex<HashMap<String, usize>>,
}

impl<L, R> ConversationSummaryScheduler<L, R>
where
    L: Clone + AgentChatReadLedger + ConversationArtifactLedger,
    R: Clone + ConversationSummaryRunner,
{
    #[must_use]
    pub fn new(ledger: L, runner: R) -> Self {
        Self {
            ledger,
            runner,
            failed_recaps: Mutex::new(HashMap::new()),
        }
    }

    pub fn schedule(&self, conversation_id: &str) -> Result<Vec<SummaryFailure>, RuntimeError> {
        if self
            .ledger
            .agent_chat_conversation_temporary(conversation_id)?
        {
            return Ok(Vec::new());
        }
        let reads = AgentChatReadService::new(self.ledger.clone());
        let detail = reads.detail(conversation_id)?;
        let events = transcript(&reads, conversation_id)?;
        let artifacts = self.ledger.list_conversation_artifacts(conversation_id)?;
        let requests = scheduled_requests(
            conversation_id,
            provider_name(detail.summary.selection.provider),
            summary_model(&detail.summary.selection),
            &events,
            &artifacts,
        )?;
        let service = ConversationSummaryService::new(self.ledger.clone(), self.runner.clone());
        let mut failures = Vec::new();
        for request in requests {
            let is_recap = request.kind == ConversationSummaryKind::Recap;
            let turns = request.source_turn_ids.len();
            if is_recap && self.failed_recently(conversation_id, turns) {
                continue;
            }
            let supersedes =
                latest(&artifacts, request.kind).map(|value| value.artifact_id.clone());
            if let Err(error) = service.generate(
                &request,
                detail.summary.account_id.as_deref(),
                format!("summary:{}", ReceiptId::new().0),
                supersedes,
            ) {
                if is_recap {
                    self.failed_recaps().insert(conversation_id.into(), turns);
                }
                failures.push(SummaryFailure {
                    kind: request.kind,
                    error,
                });
            } else if is_recap {
                self.failed_recaps().remove(conversation_id);
            }
        }
        Ok(failures)
    }

    fn failed_recently(&self, conversation_id: &str, turns: usize) -> bool {
        self.failed_recaps()
            .get(conversation_id)
            .is_some_and(|failed| failed.abs_diff(turns) < RECAP_RETRY_TURNS)
    }

    fn failed_recaps(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        self.failed_recaps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn transcript<L: AgentChatReadLedger>(
    reads: &AgentChatReadService<L>,
    conversation_id: &str,
) -> Result<Vec<gent_types::NormalizedTranscriptEvent>, RuntimeError> {
    let mut after = None;
    let mut events = Vec::new();
    loop {
        let page = reads.transcript(conversation_id, after, 100)?;
        events.extend(page.events);
        let Some(cursor) = page.next_after_cursor else {
            return Ok(events);
        };
        after = Some(cursor);
    }
}

fn provider_name(provider: gent_types::AgentChatProvider) -> &'static str {
    match provider {
        gent_types::AgentChatProvider::Claude => "claude",
        gent_types::AgentChatProvider::Codex => "codex",
        gent_types::AgentChatProvider::Claurst => "claurst",
    }
}

#[must_use]
pub fn summary_model(selection: &gent_types::AgentChatSelection) -> &str {
    match selection.provider {
        gent_types::AgentChatProvider::Claude => "haiku",
        gent_types::AgentChatProvider::Codex => "gpt-6-luna",
        gent_types::AgentChatProvider::Claurst => &selection.model,
    }
}

fn latest(
    artifacts: &[ConversationArtifact],
    kind: ConversationSummaryKind,
) -> Option<&ConversationArtifact> {
    let kind = kind.artifact_kind();
    artifacts
        .iter()
        .rev()
        .find(|artifact| artifact.kind == kind)
}
