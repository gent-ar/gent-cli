use gent_ports::{ConversationSummaryLedger, ConversationSummaryRunner};
use gent_types::{AgentChatProvider, AgentChatSelection, ReceiptId};

use crate::{
    RuntimeError,
    conversation_summary::{ConversationSummaryRequest, WrittenSummaries, prompt},
    conversation_summary_due::wanted,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletedTurn {
    pub conversation_id: String,
    pub turn_id: String,
}

#[derive(Clone, Debug)]
pub struct ConversationSummaryScheduler<L> {
    ledger: L,
}

impl<L: ConversationSummaryLedger> ConversationSummaryScheduler<L> {
    #[must_use]
    pub const fn new(ledger: L) -> Self {
        Self { ledger }
    }

    pub fn due(
        &self,
        turn: &CompletedTurn,
    ) -> Result<Option<ConversationSummaryRequest>, RuntimeError> {
        let Some(material) = self
            .ledger
            .summary_material(&turn.conversation_id, &turn.turn_id)?
        else {
            return Ok(None);
        };
        let wanted = wanted(&material, |turn_ids| {
            self.ledger.summary_files(&turn.conversation_id, turn_ids)
        })?;
        if !wanted.title && !wanted.recap {
            return Ok(None);
        }
        Ok(Some(ConversationSummaryRequest {
            conversation_id: turn.conversation_id.clone(),
            provider: provider_name(material.selection.provider).into(),
            model: summary_model(&material.selection).into(),
            account_id: material.account_id.clone(),
            wanted,
            prompt: prompt(&material, wanted),
            material,
        }))
    }

    pub fn settle(
        &self,
        request: &ConversationSummaryRequest,
        written: WrittenSummaries,
    ) -> Result<(), RuntimeError> {
        let settlement = request.settlement(written, || format!("summary:{}", ReceiptId::new().0));
        Ok(self.ledger.settle_summary(&settlement)?)
    }

    pub fn update(
        &self,
        turn: &CompletedTurn,
        runner: &impl ConversationSummaryRunner,
    ) -> Result<(), RuntimeError> {
        let Some(request) = self.due(turn)? else {
            return Ok(());
        };
        let written = runner
            .run_summary(
                &request.provider,
                request.account_id.as_deref(),
                &request.model,
                &request.prompt,
            )
            .map_err(RuntimeError::Port)
            .and_then(|response| Ok(request.read(&response.text)?));
        match written {
            Ok(written) => self.settle(&request, written),
            Err(error) => {
                self.settle(&request, WrittenSummaries::default())?;
                Err(error)
            }
        }
    }
}

const fn provider_name(provider: AgentChatProvider) -> &'static str {
    match provider {
        AgentChatProvider::Claude => "claude",
        AgentChatProvider::Codex => "codex",
        AgentChatProvider::Claurst => "claurst",
    }
}

#[must_use]
pub fn summary_model(selection: &AgentChatSelection) -> &str {
    match selection.provider {
        AgentChatProvider::Claude => "haiku",
        AgentChatProvider::Codex => "gpt-6-luna",
        AgentChatProvider::Claurst => &selection.model,
    }
}
