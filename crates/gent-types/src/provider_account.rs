use serde::{Deserialize, Serialize};

use crate::{AgentChatProvider, AgentChatRejection};

pub const DEFAULT_PROVIDER_ACCOUNT_ID: &str = "default";
pub const MAX_ADDED_PROVIDER_ACCOUNTS: usize = 8;
pub const MAX_PROVIDER_ACCOUNT_LABEL_CHARS: usize = 64;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAccount {
    pub account_id: String,
    pub provider: AgentChatProvider,
    pub label: String,
    pub created_at_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAccountSignOut {
    SignedOut,
    NotConfirmed,
}

impl crate::AgentChatConversationSummary {
    #[must_use]
    pub fn chosen_account(&self) -> &str {
        self.account_id
            .as_deref()
            .unwrap_or(DEFAULT_PROVIDER_ACCOUNT_ID)
    }
}

pub fn provider_account_label(value: &str) -> Result<&str, AgentChatRejection> {
    let label = value.trim();
    let length = label.chars().count();
    ((1..=MAX_PROVIDER_ACCOUNT_LABEL_CHARS).contains(&length)
        && !label.chars().any(char::is_control))
    .then_some(label)
    .ok_or(AgentChatRejection::ProviderAccountLabelInvalid)
}
