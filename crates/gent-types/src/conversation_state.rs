use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatConversationState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until_unix_ms: Option<u64>,
    pub unread: bool,
    pub resume_at_reset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limit_resume: Option<UsageLimitResume>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationReference {
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CarriedTo {
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CarriedTask {
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageLimitResume {
    pub resume_at_unix_ms: u64,
    pub attempt: u8,
    pub max_attempts: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentChatConversationStateChange {
    Pin,
    Unpin,
    Archive,
    Unarchive,
    Settle,
    Unsettle,
    Snooze { until_unix_ms: u64 },
    Unsnooze,
    MarkUnread,
    ResumeAtReset { enabled: bool },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DueUsageLimitResume {
    pub conversation_id: crate::AgentChatConversationId,
    pub turn_id: String,
    pub resume_at_unix_ms: u64,
    pub goal_id: Option<String>,
}
