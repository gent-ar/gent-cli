use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection, PermissionMode,
    SubagentModel,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexTurnOptions {
    model: Option<String>,
    effort: CodexTurnEffort,
    sandbox: CodexSandboxPolicy,
    approval: CodexApprovalPolicy,
    plan: bool,
    text_only: bool,
    configured_append_system_prompt: Option<String>,
    subagents: Option<SubagentModel>,
    ephemeral: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CodexApprovalPolicy {
    Untrusted,
    OnRequest,
    Never,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodexTurnEffort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl From<AgentChatEffort> for CodexTurnEffort {
    fn from(effort: AgentChatEffort) -> Self {
        match effort {
            AgentChatEffort::Low => Self::Low,
            AgentChatEffort::Medium => Self::Medium,
            AgentChatEffort::High => Self::High,
            AgentChatEffort::XHigh => Self::XHigh,
            AgentChatEffort::Max => Self::Max,
            AgentChatEffort::Ultra => Self::Ultra,
        }
    }
}

impl CodexTurnEffort {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexSandboxPolicy {
    ReadOnly,
    WorkspaceWrite { writable_root: Option<String> },
    DangerFullAccess,
    ExternalSandbox,
}

impl CodexTurnOptions {
    pub fn from_selection(
        selection: &AgentChatSelection,
        working_directory: Option<&str>,
    ) -> Result<Self, CodexSessionError> {
        Self::from_selection_with_permissions(
            selection,
            working_directory,
            PermissionMode::AskEveryTime,
        )
    }

    pub fn from_selection_with_permissions(
        selection: &AgentChatSelection,
        working_directory: Option<&str>,
        permission_mode: PermissionMode,
    ) -> Result<Self, CodexSessionError> {
        if selection.provider != AgentChatProvider::Codex {
            return Err(CodexSessionError::UnsupportedSelection);
        }
        if selection.validate().is_err() {
            return Err(CodexSessionError::InvalidModel);
        }
        let mode_sandbox = match selection.mode {
            AgentChatMode::Ask | AgentChatMode::Plan => CodexSandboxPolicy::ReadOnly,
            AgentChatMode::Agent => CodexSandboxPolicy::WorkspaceWrite {
                writable_root: working_directory.map(str::to_owned),
            },
        };
        let sandbox = if permission_mode == PermissionMode::Bypass
            && selection.mode == AgentChatMode::Agent
        {
            CodexSandboxPolicy::DangerFullAccess
        } else {
            mode_sandbox
        };
        let approval = match (selection.mode, permission_mode) {
            (AgentChatMode::Ask, _) | (_, PermissionMode::Autonomous) => {
                CodexApprovalPolicy::OnRequest
            }
            (_, PermissionMode::Bypass) => CodexApprovalPolicy::Never,
            (_, PermissionMode::AskEveryTime | PermissionMode::AutoAcceptEdits) => {
                CodexApprovalPolicy::Untrusted
            }
        };
        Ok(Self {
            model: (selection.model != "default").then(|| selection.model.clone()),
            effort: selection.effort.into(),
            sandbox,
            approval,
            plan: selection.mode == AgentChatMode::Plan,
            text_only: false,
            configured_append_system_prompt: None,
            subagents: None,
            ephemeral: false,
        })
    }

    pub fn summary(model: impl Into<String>) -> Result<Self, CodexSessionError> {
        let model = model.into();
        (!model.trim().is_empty() && !model.contains('\0'))
            .then_some(Self {
                model: (model != "default").then_some(model),
                effort: CodexTurnEffort::Low,
                sandbox: CodexSandboxPolicy::ReadOnly,
                approval: CodexApprovalPolicy::Never,
                plan: false,
                text_only: false,
                configured_append_system_prompt: None,
                subagents: None,
                ephemeral: false,
            })
            .ok_or(CodexSessionError::InvalidModel)
    }

    pub fn text(model: impl Into<String>) -> Result<Self, CodexSessionError> {
        Self::summary(model).map(|options| Self {
            text_only: true,
            ..options
        })
    }

    #[must_use]
    pub fn with_conversation_config(
        mut self,
        system_prompt: Option<String>,
        append_system_prompt: bool,
    ) -> Self {
        self.configured_append_system_prompt = system_prompt.filter(|_| append_system_prompt);
        self
    }

    #[must_use]
    pub fn with_subagent_model(mut self, subagents: Option<SubagentModel>) -> Self {
        self.subagents = subagents;
        self
    }

    #[must_use]
    pub const fn subagent_model(&self) -> Option<&SubagentModel> {
        self.subagents.as_ref()
    }

    pub(crate) const fn is_text_only(&self) -> bool {
        self.text_only
    }

    pub(crate) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub(super) fn resolve_provider_default(
        mut self,
        model: String,
    ) -> Result<Self, CodexSessionError> {
        if self.model.is_some()
            || model.is_empty()
            || model.len() > 512
            || model.contains('\0')
            || model == "default"
        {
            return Err(CodexSessionError::ProviderDefaultUnavailable);
        }
        self.model = Some(model);
        Ok(self)
    }

    pub(crate) fn effort(&self) -> &'static str {
        self.effort.as_str()
    }

    pub(super) fn retarget(&mut self, next: &Self) -> Result<(), CodexSessionError> {
        if next.model.is_none() {
            return Err(CodexSessionError::ProviderDefaultUnavailable);
        }
        self.model.clone_from(&next.model);
        self.effort = next.effort;
        Ok(())
    }

    pub(super) fn bind_external_sandbox(&mut self) {
        self.sandbox = CodexSandboxPolicy::ExternalSandbox;
    }

    pub(crate) fn sandbox(&self) -> &CodexSandboxPolicy {
        &self.sandbox
    }

    fn approval(&self) -> &'static str {
        match self.approval {
            CodexApprovalPolicy::Untrusted => "untrusted",
            CodexApprovalPolicy::OnRequest => "on-request",
            CodexApprovalPolicy::Never => "never",
        }
    }
}

#[path = "ephemeral.rs"]
mod ephemeral;
#[path = "turn_parameters.rs"]
mod parameters;
pub(crate) use parameters::turn_parameters;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexSessionConfig {
    pub working_directory: Option<String>,
    pub resume_thread_id: Option<String>,
    pub turn_options: CodexTurnOptions,
    pub mcp_servers: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexSessionIngress {
    Send(Vec<Vec<u8>>),
    Ready { thread_id: String },
    TurnStarted,
    TurnEnded,
    ProviderTurnStarted,
    Ignored,
    Steer(super::CodexSteerOutcome),
    Settings(super::CodexSettingsOutcome),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CodexSessionError {
    #[error("the Codex working directory must be non-empty and within the driver limit")]
    InvalidWorkingDirectory,
    #[error("the Codex native thread identity must be non-empty and within the driver limit")]
    InvalidThreadId,
    #[error("a Codex user prompt must be non-empty and within the driver limit")]
    InvalidPrompt,
    #[error("the Codex app-server thread is not ready for a user turn")]
    ThreadNotReady,
    #[error("the Codex app-server already has a live or pending user turn")]
    TurnAlreadyActive,
    #[error("the Codex app-server has no live turn")]
    TurnNotActive,
    #[error("the Codex app-server already has a pending interrupt request")]
    InterruptAlreadyRequested,
    #[error("the Codex app-server session previously failed")]
    SessionFailed,
    #[error("the Codex app-server request identifier space is exhausted")]
    RequestIdExhausted,
    #[error("the Codex app-server returned a malformed response")]
    MalformedResponse,
    #[error("the Codex app-server returned an uncorrelated response")]
    UncorrelatedResponse,
    #[error("the Codex app-server rejected a correlated request")]
    RequestRejected,
    #[error("the resumed Codex thread did not match the exact recorded identity")]
    ResumedThreadMismatch,
    #[error("the Codex app-server no longer has the resumed thread")]
    ResumedThreadUnavailable,
    #[error("the Codex turn notification and response disagreed")]
    TurnIdentityMismatch,
    #[error("the Codex app-server frame could not be encoded")]
    Serialization,
    #[error("the durable selection is not a Codex selection")]
    UnsupportedSelection,
    #[error("the Codex model must be non-empty and within the driver limit")]
    InvalidModel,
    #[error("Codex did not publish one unambiguous available default model")]
    ProviderDefaultUnavailable,
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
