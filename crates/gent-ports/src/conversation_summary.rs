use gent_types::TokenUsage;

use crate::PortError;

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
