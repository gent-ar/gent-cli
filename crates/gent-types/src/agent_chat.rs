//! Public, provider-neutral read models for a future agent-chat client.
//!
//! These values intentionally exclude provider-native session identifiers,
//! credentials, endpoint configuration, and unnormalized provider payloads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[path = "agent_chat_selection_update.rs"]
mod selection_update;
#[path = "agent_chat_summary_facts.rs"]
mod summary_facts;
pub use selection_update::{
    AgentChatSelectionApplication, AgentChatSelectionPending, AgentChatSelectionPendingReason,
    AgentChatSelectionSettlement,
};
pub use summary_facts::{
    AgentChatBackgroundWork, AgentChatConversationGoal, AgentChatOpenTask, AgentChatOpenTaskState,
    AgentChatOpenTasks, AgentChatRunState, AgentChatTurnEnd,
};

/// A public provider choice supported by the agent-chat surface.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatProvider {
    Claude,
    Codex,
    Claurst,
}

impl AgentChatProvider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Claurst];

    #[must_use]
    pub const fn queue_delivery(self) -> AgentChatQueueDelivery {
        match self {
            Self::Claude | Self::Codex => AgentChatQueueDelivery::JoinTurn,
            Self::Claurst => AgentChatQueueDelivery::NextTurn,
        }
    }

    #[must_use]
    pub const fn withdraws_joined_prompts(self) -> bool {
        !matches!(self, Self::Codex)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentChatQueueDelivery {
    JoinTurn,
    NextTurn,
}

/// The user-visible model and execution preferences chosen for a conversation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatSelection {
    pub provider: AgentChatProvider,
    pub model: String,
    pub effort: AgentChatEffort,
    pub mode: AgentChatMode,
}

/// Largest accepted UTF-8 model identifier at the public Gent boundary.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentModel {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<AgentChatEffort>,
}

pub(crate) const MAX_AGENT_CHAT_MODEL_BYTES: usize = 512;

/// A selection field failed the provider-neutral durable contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AgentChatSelectionError {
    /// A model identifier cannot be empty, contain a NUL, or exceed the fixed bound.
    #[error("the agent-chat model identifier is invalid")]
    InvalidModel,
}

impl AgentChatSelection {
    /// Validates only provider-neutral durable selection fields.
    ///
    /// Provider-specific model catalogs and native flags stay at their private adapter boundary.
    ///
    /// # Errors
    /// Returns an error for an empty, NUL-containing, or overlong model identifier.
    pub fn validate(&self) -> Result<(), AgentChatSelectionError> {
        let model = self.model.trim();
        if model.is_empty()
            || self.model.len() > MAX_AGENT_CHAT_MODEL_BYTES
            || self.model.contains('\0')
        {
            return Err(AgentChatSelectionError::InvalidModel);
        }
        Ok(())
    }
}

/// The bounded effort choices which a compatible agent-chat client may render.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatEffort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl AgentChatEffort {
    #[must_use]
    pub fn nearest_in(self, supported: &[Self]) -> Self {
        supported
            .iter()
            .copied()
            .min_by_key(|effort| ((*effort as u8).abs_diff(self as u8), *effort))
            .unwrap_or(self)
    }
}

/// The bounded interaction modes which a compatible agent-chat client may render.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatMode {
    Ask,
    Plan,
    Agent,
}

/// Content-light metadata used to render a conversation list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatConversationSummary {
    pub conversation_id: String,
    pub title: Option<String>,
    #[serde(default)]
    pub recap: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub mcp_server_count: u16,
    #[serde(default)]
    pub mcp_server_names: Vec<String>,
    pub updated_at_unix_ms: u64,
    pub selection: AgentChatSelection,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selection_applies_next_turn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_pending: Option<crate::AgentChatSelectionPending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_delivery: Option<AgentChatQueueDelivery>,
    #[serde(default)]
    pub containment: crate::Containment,
    #[serde(default)]
    pub live_turn: Option<crate::LiveTurn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::AgentChatConversationWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default)]
    pub state: crate::AgentChatConversationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_tasks: Option<AgentChatOpenTasks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<AgentChatConversationGoal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_to: Option<crate::CarriedTo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_from: Option<crate::ConversationReference>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks_user: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_cause: Option<crate::TurnTerminalCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_ended: Option<AgentChatTurnEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_work: Option<AgentChatBackgroundWork>,
}

/// A run visible to a chat client without exposing a provider-native session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatRun {
    pub run_id: String,
    pub parent_run_id: Option<String>,
    pub selection: AgentChatSelection,
    pub state: AgentChatRunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// The complete read model for one selected conversation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatConversationDetail {
    pub summary: AgentChatConversationSummary,
    /// The one durable run currently selected for future prompts.
    pub current_run_id: String,
    pub runs: Vec<AgentChatRun>,
}

/// A normalized kind of transcript entry. It is never a raw provider event.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum NormalizedTranscriptKind {
    UserMessage,
    AssistantMessage,
    Thinking,
    ToolActivity,
    Notice,
    Plan,
}

/// One ordered, provider-neutral event in a readable conversation transcript.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedTranscriptEvent {
    pub cursor: u64,
    pub event_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub kind: NormalizedTranscriptKind,
    pub text: String,
    pub is_partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::AgentChatPromptOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::AttachmentReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<crate::AgentChatFailureCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_unix_ms: Option<u64>,
}

/// Provider-normalized transcript content before the durable ledger assigns its cursor.
///
/// A producer supplies a stable event identity; clients never choose the cursor.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedTranscriptAppend {
    pub event_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub kind: NormalizedTranscriptKind,
    pub text: String,
    pub is_partial: bool,
}

/// A cursor-paginated, ordered page of normalized transcript events.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedTranscriptPage {
    pub conversation_id: String,
    pub events: Vec<NormalizedTranscriptEvent>,
    pub next_after_cursor: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatProjectionEvent {
    pub cursor: u64,
    pub source_event_id: String,
    pub kind: String,
    pub payload: Value,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatProjectionPage {
    pub conversation_id: String,
    pub events: Vec<AgentChatProjectionEvent>,
    pub next_after_cursor: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatProjectionTail {
    pub conversation_id: String,
    pub cursor: u64,
    pub transcript: Vec<AgentChatProjectionEvent>,
    pub activity: Vec<AgentChatProjectionEvent>,
    pub transcript_truncated: bool,
    pub activity_truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::{
        AgentChatConversationSummary, AgentChatEffort, AgentChatMode, AgentChatProvider,
        AgentChatSelection, AgentChatSelectionError, MAX_AGENT_CHAT_MODEL_BYTES,
        NormalizedTranscriptAppend, NormalizedTranscriptEvent, NormalizedTranscriptKind,
    };
    use serde_json::json;

    #[test]
    fn selection_serializes_with_stable_public_names() {
        let selection = AgentChatSelection {
            provider: AgentChatProvider::Codex,
            model: "gpt-5.6".into(),
            effort: AgentChatEffort::High,
            mode: AgentChatMode::Plan,
        };
        assert_eq!(
            serde_json::to_value(selection).unwrap(),
            json!({ "provider": "codex", "model": "gpt-5.6", "effort": "high", "mode": "plan" })
        );
    }

    #[test]
    fn selection_model_is_bounded_without_constraining_provider_catalogs() {
        let selection = AgentChatSelection {
            provider: AgentChatProvider::Codex,
            model: "gpt-5.6".into(),
            effort: AgentChatEffort::Medium,
            mode: AgentChatMode::Plan,
        };
        assert!(selection.validate().is_ok());
        assert_eq!(
            AgentChatSelection {
                model: " \t".into(),
                ..selection.clone()
            }
            .validate(),
            Err(AgentChatSelectionError::InvalidModel)
        );
        assert_eq!(
            AgentChatSelection {
                model: "m".repeat(MAX_AGENT_CHAT_MODEL_BYTES + 1),
                ..selection
            }
            .validate(),
            Err(AgentChatSelectionError::InvalidModel)
        );
    }

    #[test]
    fn public_read_models_reject_unknown_fields() {
        let summary = json!({
            "conversationId": "c1", "title": "A chat", "updatedAtUnixMs": 1,
            "selection": { "provider": "claude", "model": "haiku", "effort": "low", "mode": "ask" },
            "providerSessionId": "must-not-cross-the-contract"
        });
        assert!(serde_json::from_value::<AgentChatConversationSummary>(summary).is_err());

        let event = json!({
            "cursor": 1, "eventId": "e1", "turnId": "t1", "runId": "r1",
            "kind": "assistantMessage", "text": "hello", "isPartial": false,
            "credentials": "must-not-cross-the-contract"
        });
        assert!(serde_json::from_value::<NormalizedTranscriptEvent>(event).is_err());
    }

    #[test]
    fn normalized_event_round_trips_without_provider_payload() {
        let event = NormalizedTranscriptEvent {
            cursor: 1,
            event_id: "event-1".into(),
            turn_id: "turn-1".into(),
            run_id: "run-1".into(),
            kind: NormalizedTranscriptKind::AssistantMessage,
            text: "Hello".into(),
            is_partial: false,
            failure_code: None,
            resets_at: None,
            recorded_at_unix_ms: Some(1_764_201_600_123),
            origin: None,
            attachments: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap()["recordedAtUnixMs"],
            json!(1_764_201_600_123_u64)
        );
        assert_eq!(
            serde_json::from_value::<NormalizedTranscriptEvent>(
                serde_json::to_value(&event).unwrap()
            )
            .unwrap(),
            event
        );
    }

    #[test]
    fn thinking_transcript_kind_has_a_stable_public_wire_name() {
        assert_eq!(
            serde_json::to_value(NormalizedTranscriptKind::Thinking).unwrap(),
            json!("thinking")
        );
        assert_eq!(
            serde_json::from_value::<NormalizedTranscriptKind>(json!("thinking")).unwrap(),
            NormalizedTranscriptKind::Thinking
        );
    }

    #[test]
    fn append_value_cannot_claim_a_durable_cursor() {
        let append = serde_json::json!({
            "eventId": "event-1", "turnId": "turn-1", "runId": "run-1",
            "kind": "assistantMessage", "text": "Hello", "isPartial": false
        });
        assert!(serde_json::from_value::<NormalizedTranscriptAppend>(append).is_ok());
    }
}
