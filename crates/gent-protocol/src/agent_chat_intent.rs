use gent_types::{
    AgentChatConversationId, AgentChatDecisionId, AgentChatDecisionResponse,
    AgentChatPromptDelivery, AgentChatRequestId, AgentChatRunId, AgentChatSelection,
    AwaitedConversation, ContextPolicy, ConversationMessageDelivery, ConversationWaitResult,
    LinkedConversations, NormalizedTranscriptEvent, NormalizedTranscriptKind, Receipt,
};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_INTENTS_CAPABILITY: &str = "agent-chat-intents-v1";
pub const AGENT_CHAT_STEER_TURN_CAPABILITY: &str = "agent-chat-steer-turn-v1";
pub const AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY: &str = "agent-chat-transcript-import-v1";
pub const AGENT_CHAT_ARCHIVE_CAPABILITY: &str = "agent-chat-archive-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoricalTranscriptEntry {
    pub source_id: String,
    pub kind: NormalizedTranscriptKind,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentChatIntentFrame {
    SteerPromptForTurn(crate::AgentChatSteerPrompt),
    WarmProvider(crate::AgentChatProviderWarm),
    ProviderWarm(crate::AgentChatProviderWarmResult),
    CreateConversation {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        workspace_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<AgentChatSelection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        temporary: bool,
    },
    CreateWorktreeConversation {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        workspace_path: String,
        branch: String,
        selection: AgentChatSelection,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
    },
    ImportTranscript {
        request_id: AgentChatRequestId,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
        entries: Vec<HistoricalTranscriptEntry>,
    },
    SendPrompt {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        text: String,
        attachment_ids: Vec<String>,
    },
    QueuePrompt {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        text: String,
        attachment_ids: Vec<String>,
    },
    SendPromptWithTools {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        text: String,
        attachment_ids: Vec<String>,
        tool_source_ids: Vec<String>,
    },
    QueuePromptWithTools {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        text: String,
        attachment_ids: Vec<String>,
        tool_source_ids: Vec<String>,
    },
    CancelQueuedPrompt {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        message_id: String,
    },
    QueuedPromptCanceled {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        message_id: String,
    },
    ArchiveConversation {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
    },
    ConversationArchived {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
    },
    DiscardConversation(crate::AgentChatDiscard),
    ConversationDiscarded(crate::AgentChatDiscard),
    RenameConversation(crate::AgentChatRename),
    ConversationRenamed(crate::AgentChatRenamed),
    CarryOverOpenTasks(crate::AgentChatCarryOver),
    OpenTasksCarriedOver(crate::AgentChatCarriedOver),
    RunUserCommand(crate::AgentChatRunUserCommand),
    UserCommandStarted(crate::AgentChatUserCommandStarted),
    StopUserCommand(crate::AgentChatStopUserCommand),
    UserCommandStopRequested(crate::AgentChatUserCommandStopRequested),
    SteerQueuedPromptForTurn {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        message_id: String,
        expected_run_id: AgentChatRunId,
        expected_turn_id: String,
    },
    SteerQueuedPrompt {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        message_id: String,
    },
    QueuedPromptSteered {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        message_id: String,
    },
    ContinueFromSavedHistory {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        message_id: String,
    },
    SwitchSelection {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        parent_run_id: AgentChatRunId,
        selection: AgentChatSelection,
        context_policy: ContextPolicy,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
    },
    Interrupt {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_turn_id: Option<String>,
    },
    Decision {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        conversation_id: AgentChatConversationId,
        decision_id: AgentChatDecisionId,
        response: AgentChatDecisionResponse,
    },
    Subscribe {
        request_id: AgentChatRequestId,
        conversation_id: AgentChatConversationId,
        after_cursor: u64,
    },
    SubscriptionEvent {
        request_id: AgentChatRequestId,
        event: NormalizedTranscriptEvent,
    },
    SubscriptionEnded {
        request_id: AgentChatRequestId,
        reason: AgentChatSubscriptionEnd,
    },
    Created {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
    },
    TranscriptImported {
        request_id: AgentChatRequestId,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
        imported_count: u16,
    },
    Switched {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        parent_run_id: AgentChatRunId,
        run_id: AgentChatRunId,
        context_policy: ContextPolicy,
        context_through_ordinal: u64,
    },
    Accepted {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
        turn_id: String,
        message_id: String,
        delivery: AgentChatPromptDelivery,
    },
    Interrupted {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
    },
    ForkConversation {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        source_conversation_id: AgentChatConversationId,
        fork_through_message_id: String,
    },
    Forked {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        source_conversation_id: AgentChatConversationId,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
    },
    CreateLinkedConversation(crate::conversation_links::LinkedConversationCreate),
    LinkedConversationCreated {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        parent_conversation_id: AgentChatConversationId,
        conversation_id: AgentChatConversationId,
        run_id: AgentChatRunId,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awaited: Option<Box<AwaitedConversation>>,
    },
    SendToConversation {
        request_id: AgentChatRequestId,
        receipt_id: gent_types::ReceiptId,
        from_conversation_id: AgentChatConversationId,
        target_conversation_id: AgentChatConversationId,
        message: String,
    },
    ConversationMessageDelivered {
        request_id: AgentChatRequestId,
        receipt: Receipt,
        from_conversation_id: AgentChatConversationId,
        target_conversation_id: AgentChatConversationId,
        delivery: ConversationMessageDelivery,
        message_id: String,
    },
    WaitForConversations {
        request_id: AgentChatRequestId,
        from_conversation_id: AgentChatConversationId,
        conversation_ids: Vec<AgentChatConversationId>,
        timeout_seconds: u32,
    },
    ConversationWaitSettled {
        request_id: AgentChatRequestId,
        from_conversation_id: AgentChatConversationId,
        results: Vec<ConversationWaitResult>,
        timed_out: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        message_waiting: bool,
    },
    ListLinkedConversations {
        request_id: AgentChatRequestId,
        conversation_id: AgentChatConversationId,
    },
    ConversationLinks {
        request_id: AgentChatRequestId,
        conversation_id: AgentChatConversationId,
        links: LinkedConversations,
    },
    ReadConversationHistory(crate::conversation_links::ConversationHistoryRead),
    ConversationHistory(crate::conversation_links::ConversationHistoryReply),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatSubscriptionEnd {
    ResyncRequired,
    ServerClosing,
}

#[cfg(test)]
#[path = "agent_chat_intent_tests.rs"]
mod tests;
