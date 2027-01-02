#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AgentChatRejection {
    #[error("the running turn must settle before a checkpoint can be restored")]
    CheckpointRestoreBlockedByActiveTurn,
    #[error("a turn in another conversation is using the files this restore would change")]
    CheckpointRestoreBlockedByWorkspaceTurn,
    #[error("the planning turn must settle before its plan can be approved")]
    PlanApprovalBlockedByActiveTurn,
    #[error("this plan revision is no longer awaiting review")]
    PlanNotReviewable,
    #[error("the plan can be approved only from the conversation's current run")]
    PlanApprovalParentNotCurrent,
    #[error("the workspace permission policy changed after the plan was shown")]
    PlanApprovalPolicyChanged,
    #[error("the selection can change only from the conversation's current run")]
    SelectionSwitchParentNotCurrent,
    #[error("the selection cannot change while provider installation is reserved for a prompt")]
    SelectionSwitchBlockedByProvisioning,
    #[error("the prompt is no longer queued, or its provider has already taken it")]
    QueuedPromptNotCancelable,
    #[error("the prompt is no longer queued for delivery into this conversation")]
    QueuedPromptNotSteerable,
    #[error("Gentd is still recovering provider lifecycles; retry the prompt shortly")]
    LifecycleRecoveryInProgress,
    #[error("Gentd is shutting down and no longer accepts prompts")]
    LifecycleShuttingDown,
    #[error("the conversation does not exist")]
    ConversationNotFound,
    #[error("the conversation is archived and accepts no new prompts")]
    ConversationArchived,
    #[error("only a temporary conversation can be discarded")]
    ConversationNotTemporary,
    #[error("the selected model is not offered by this provider")]
    SelectionModelUnavailable,
    #[error("the selected model does not offer this effort")]
    SelectionEffortUnavailable,
    #[error("the selected provider is not one Gent can run")]
    SelectionProviderUnknown,
    #[error("the selected provider is not installed or not signed in")]
    SelectionProviderUnavailable,
    #[error("nothing is running in this conversation to interrupt")]
    NothingToInterrupt,
    #[error(
        "the prompt is larger than the 1048576 bytes Gentd accepts inline; send long text as an attachment"
    )]
    PromptTooLarge,
    #[error("the title is longer than 120 bytes or contains a control character")]
    TitleInvalid,
    #[error("the command is empty, longer than 65536 bytes, or contains a NUL character")]
    UserCommandInvalid,
    #[error("the snooze time has already passed")]
    SnoozeTimePassed,
    #[error("the provider account does not exist")]
    ProviderAccountNotFound,
    #[error("the provider account of this conversation was removed; choose another account")]
    ProviderAccountRemoved,
    #[error("the provider account is still in use")]
    ProviderAccountInUse,
    #[error("the account name must be 1 to 64 characters without control characters")]
    ProviderAccountLabelInvalid,
    #[error("this provider already has 8 added accounts")]
    ProviderAccountLimitReached,
    #[error("this provider does not support added accounts")]
    ProviderAccountUnsupported,
    #[error("this workspace contains the added accounts; use the default account here")]
    ProviderAccountInsideWorkspace,
    #[error("a workspace cannot be inside the added accounts")]
    WorkspaceInsideProviderAccounts,
    #[error("the conversation is still running; carry its tasks over once it stops")]
    CarryOverSourceRunning,
    #[error("the conversation has no open tasks left to carry over")]
    CarryOverNoOpenTasks,
}

impl AgentChatRejection {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::CheckpointRestoreBlockedByActiveTurn => "checkpointRestoreBlockedByActiveTurn",
            Self::CheckpointRestoreBlockedByWorkspaceTurn => {
                "checkpointRestoreBlockedByWorkspaceTurn"
            }
            Self::PlanApprovalBlockedByActiveTurn => "planApprovalBlockedByActiveTurn",
            Self::PlanNotReviewable => "planNotReviewable",
            Self::PlanApprovalParentNotCurrent => "planApprovalParentNotCurrent",
            Self::PlanApprovalPolicyChanged => "planApprovalPolicyChanged",
            Self::SelectionSwitchParentNotCurrent => "selectionSwitchParentNotCurrent",
            Self::SelectionSwitchBlockedByProvisioning => "selectionSwitchBlockedByProvisioning",
            Self::QueuedPromptNotCancelable => "queuedPromptNotCancelable",
            Self::QueuedPromptNotSteerable => "queuedPromptNotSteerable",
            Self::LifecycleRecoveryInProgress => "lifecycleRecoveryInProgress",
            Self::LifecycleShuttingDown => "lifecycleShuttingDown",
            Self::ConversationNotFound => "conversationNotFound",
            Self::ConversationArchived => "conversationArchived",
            Self::ConversationNotTemporary => "conversationNotTemporary",
            Self::SelectionModelUnavailable => "selectionModelUnavailable",
            Self::SelectionEffortUnavailable => "selectionEffortUnavailable",
            Self::SelectionProviderUnknown => "selectionProviderUnknown",
            Self::SelectionProviderUnavailable => "selectionProviderUnavailable",
            Self::NothingToInterrupt => "nothingToInterrupt",
            Self::PromptTooLarge => "promptTooLarge",
            Self::TitleInvalid => "titleInvalid",
            Self::UserCommandInvalid => "userCommandInvalid",
            Self::SnoozeTimePassed => "snoozeTimePassed",
            Self::ProviderAccountNotFound => "providerAccountNotFound",
            Self::ProviderAccountRemoved => "providerAccountRemoved",
            Self::ProviderAccountInUse => "providerAccountInUse",
            Self::ProviderAccountLabelInvalid => "providerAccountLabelInvalid",
            Self::ProviderAccountLimitReached => "providerAccountLimitReached",
            Self::ProviderAccountUnsupported => "providerAccountUnsupported",
            Self::ProviderAccountInsideWorkspace => "providerAccountInsideWorkspace",
            Self::WorkspaceInsideProviderAccounts => "workspaceInsideProviderAccounts",
            Self::CarryOverSourceRunning => "carryOverSourceRunning",
            Self::CarryOverNoOpenTasks => "carryOverNoOpenTasks",
        }
    }
}
