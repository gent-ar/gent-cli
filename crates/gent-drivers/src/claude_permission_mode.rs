use gent_types::PermissionMode;

use super::ClaudePermissionMode;

impl From<PermissionMode> for ClaudePermissionMode {
    fn from(mode: PermissionMode) -> Self {
        match mode {
            PermissionMode::AskEveryTime
            | PermissionMode::AutoAcceptEdits
            | PermissionMode::Autonomous => Self::Manual,
            PermissionMode::Bypass => Self::Bypass,
        }
    }
}

impl ClaudePermissionMode {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::Bypass => "bypassPermissions",
        }
    }
}
