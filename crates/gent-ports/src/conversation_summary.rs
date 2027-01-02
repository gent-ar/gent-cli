use gent_types::{AgentChatSelection, ConversationArtifact, TokenUsage};

use crate::{LedgerError, PortError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SummaryText {
    pub text: String,
    pub usage: Option<TokenUsage>,
}

impl From<String> for SummaryText {
    fn from(text: String) -> Self {
        Self { text, usage: None }
    }
}

pub trait ConversationSummaryRunner: Send + Sync {
    fn run_summary(
        &self,
        provider: &str,
        account_id: Option<&str>,
        model_version: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SummarySettings {
    pub titles: bool,
    pub recaps: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SummaryPoint {
    pub covered_through: u64,
    pub asked_through: u64,
    pub turns: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CurrentSummary {
    pub latest_artifact_id: Option<String>,
    pub text: Option<String>,
    pub fixed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SummaryMessage {
    pub cursor: u64,
    pub turn_id: String,
    pub from_user: bool,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SummaryMaterial {
    pub selection: AgentChatSelection,
    pub account_id: Option<String>,
    pub settings: SummarySettings,
    pub title: CurrentSummary,
    pub recap: CurrentSummary,
    pub point: SummaryPoint,
    pub new_user_turns: u64,
    pub messages: Vec<SummaryMessage>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SummarySettlement {
    pub conversation_id: String,
    pub source_turn_ids: Vec<String>,
    pub expected: SummaryPoint,
    pub next: SummaryPoint,
    pub artifacts: Vec<ConversationArtifact>,
}

pub trait ConversationSummaryLedger: Send + Sync {
    fn summary_settings(&self) -> Result<SummarySettings, LedgerError>;

    fn change_summary_settings(
        &self,
        titles: Option<bool>,
        recaps: Option<bool>,
    ) -> Result<SummarySettings, LedgerError>;

    fn summary_material(
        &self,
        conversation_id: &str,
        completed_turn_id: &str,
    ) -> Result<Option<SummaryMaterial>, LedgerError>;

    fn summary_files(
        &self,
        conversation_id: &str,
        turn_ids: &[String],
    ) -> Result<usize, LedgerError>;

    fn settle_summary(&self, settlement: &SummarySettlement) -> Result<(), LedgerError>;
}
