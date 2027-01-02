use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatConversationGoal {
    pub status: crate::GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_command: bool,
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatTurnEnd {
    Interrupted,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatBackgroundWork {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub commands: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sub_agents: u32,
}

fn is_zero<Count: Default + PartialEq>(count: &Count) -> bool {
    *count == Count::default()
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentChatRunState {
    Idle,
    Running,
    WaitingForUser,
    Completed,
    Interrupted,
    Failed,
}
