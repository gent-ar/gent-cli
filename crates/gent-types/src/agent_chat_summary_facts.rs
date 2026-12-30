use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatConversationGoal {
    pub status: crate::GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatOpenTasks {
    pub done: u32,
    pub total: u32,
    pub items: Vec<AgentChatOpenTask>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatOpenTask {
    pub subject: String,
    pub state: AgentChatOpenTaskState,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatOpenTaskState {
    Pending,
    InProgress,
}

impl super::AgentChatConversationSummary {
    #[must_use]
    pub fn execution_path(&self) -> Option<&str> {
        self.worktree
            .as_ref()
            .map(|worktree| worktree.path.as_str())
            .or(self.workspace_path.as_deref())
    }
}
