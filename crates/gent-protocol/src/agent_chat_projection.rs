use gent_types::{
    AgentChatConversationDetail, AgentChatConversationSummary, ConversationActivityFact,
    ConversationTurnCursor, GoalRecord, HostEpoch, NormalizedSessionLifecycle,
    NormalizedTranscriptEvent, ProjectionLiveness, TurnRecord,
};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_PROJECTION_CAPABILITY: &str = "agent-chat-projection-v1";
pub const AGENT_CHAT_PROJECTION_WINDOW_CAPABILITY: &str = "agent-chat-projection-window-v1";
pub const AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY: &str = "agent-chat-bounded-output-v1";
pub const AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY: &str = "agent-chat-summary-follow-v1";
pub const BOUNDED_OUTPUT_TAIL_BYTES: u64 = 64 * 1024;
pub const MAX_TOOL_OUTPUT_PAGE_BYTES: u32 = 1024 * 1024;
pub const COMMAND_CATALOG_ID: &str = "commands";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisplayRecord {
    pub id: String,
    pub label: String,
    pub ordering: u32,
    pub available: bool,
    pub unavailable_reason: Option<String>,
    pub explanation: Option<String>,
    pub requires_confirmation: bool,
    pub scope: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionCursor {
    pub value: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatProjectionSnapshot {
    pub conversation: AgentChatConversationDetail,
    pub cursor: ProjectionCursor,
    pub catalogs: Vec<ProjectionCatalog>,
    pub transcript: Vec<NormalizedTranscriptEvent>,
    pub activity: Vec<ConversationActivityFact>,
    pub goal: Option<GoalRecord>,
    pub transcript_truncated: bool,
    pub activity_truncated: bool,
    pub unreadable: Vec<UnreadableProjectionRecord>,
    pub liveness: ProjectionLiveness,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectionRecordKind {
    Transcript,
    Activity,
    Lifecycle,
    Summary,
    Unrecognized,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnreadableProjectionRecord {
    pub cursor: ProjectionCursor,
    pub record_kind: ProjectionRecordKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionCatalog {
    pub catalog_id: String,
    pub selected_id: Option<String>,
    pub records: Vec<DisplayRecord>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentChatProjectionDelta {
    Transcript {
        cursor: ProjectionCursor,
        event: Box<NormalizedTranscriptEvent>,
    },
    Activity {
        cursor: ProjectionCursor,
        fact: Box<ConversationActivityFact>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript_cursor: Option<u64>,
    },
    Lifecycle {
        cursor: ProjectionCursor,
        lifecycle: NormalizedSessionLifecycle,
    },
    Catalog {
        cursor: ProjectionCursor,
        catalog: ProjectionCatalog,
    },
    Summary {
        cursor: ProjectionCursor,
        run_id: String,
        summary: Box<AgentChatConversationSummary>,
    },
    UnreadableRecord {
        cursor: ProjectionCursor,
        record_kind: ProjectionRecordKind,
    },
    ToolOutputTail {
        cursor: ProjectionCursor,
        fact: Box<ConversationActivityFact>,
        total_bytes: u64,
        omitted_bytes: u64,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentChatProjectionFrame {
    ConversationSnapshotRequest {
        request_id: String,
        conversation_id: String,
        transcript_limit: u16,
        activity_limit: u16,
    },
    ConversationSnapshot {
        request_id: String,
        snapshot: Box<AgentChatProjectionSnapshot>,
    },
    FollowConversation {
        request_id: String,
        conversation_id: String,
        after_cursor: ProjectionCursor,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bounded_through: Option<ProjectionCursor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_epoch: Option<HostEpoch>,
    },
    FollowSummaries {
        request_id: String,
        after_cursor: ProjectionCursor,
    },
    Delta {
        request_id: String,
        delta: AgentChatProjectionDelta,
    },
    Ended {
        request_id: String,
        cursor: ProjectionCursor,
    },
    ConversationTurnCursorsRequest {
        request_id: String,
        conversation_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_cursor: Option<ProjectionCursor>,
        limit: u16,
    },
    ConversationTurnCursors {
        request_id: String,
        conversation_id: String,
        turns: Vec<ConversationTurnCursor>,
        next_before_cursor: Option<ProjectionCursor>,
    },
    ConversationWindowRequest {
        request_id: String,
        conversation_id: String,
        from_cursor: ProjectionCursor,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        through_cursor: Option<ProjectionCursor>,
    },
    ConversationWindow {
        request_id: String,
        conversation_id: String,
        from_cursor: ProjectionCursor,
        last_turn: Option<TurnRecord>,
        carried: Vec<AgentChatProjectionDelta>,
        liveness: ProjectionLiveness,
    },
    ToolOutputRequest {
        request_id: String,
        conversation_id: String,
        tool_use_id: String,
        offset: u64,
        limit: u32,
    },
    ToolOutputPage {
        request_id: String,
        conversation_id: String,
        tool_use_id: String,
        offset: u64,
        text: String,
        total_bytes: u64,
        next_offset: Option<u64>,
    },
}

#[cfg(test)]
#[path = "agent_chat_projection_tests.rs"]
mod tests;
