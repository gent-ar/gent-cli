use super::{GoalRecord, GoalStatus, GoalStatusReason};
use crate::{AgentChatConversationSummary, ConversationActivityFact, TurnTerminalCause};

impl GoalStatus {
    const fn released(self) -> Self {
        match self {
            Self::SetAside => Self::Paused,
            status => status,
        }
    }
}

impl GoalRecord {
    #[must_use]
    pub fn released(&self) -> Option<Self> {
        let status = self.status.released();
        let reason = match self.reason {
            GoalStatusReason::UserCompleted => GoalStatusReason::ModelCompleted,
            GoalStatusReason::UserContinued if status == GoalStatus::Cleared => {
                GoalStatusReason::UserCleared
            }
            GoalStatusReason::UserContinued => GoalStatusReason::UserPaused,
            GoalStatusReason::ModelResumed => GoalStatusReason::UserResumed,
            reason => reason,
        };
        ((status, reason) != (self.status, self.reason)).then(|| Self {
            status,
            reason,
            ..self.clone()
        })
    }
}

impl ConversationActivityFact {
    #[must_use]
    pub fn released(&self) -> Option<Self> {
        match self {
            Self::Terminal {
                scope,
                phase,
                cause: Some(TurnTerminalCause::StorageFull | TurnTerminalCause::ProviderInterrupted),
            } => Some(Self::Terminal {
                scope: scope.clone(),
                phase: phase.clone(),
                cause: None,
            }),
            Self::GoalUpdated { scope, goal } => goal.released().map(|goal| Self::GoalUpdated {
                scope: scope.clone(),
                goal,
            }),
            _ => None,
        }
    }
}

impl AgentChatConversationSummary {
    pub fn keep_released(&mut self) {
        self.carried_to = None;
        self.carried_from = None;
        self.asks_user = false;
        self.last_turn_cause = None;
        self.last_turn_ended = None;
        self.background_work = None;
        if let Some(goal) = &mut self.goal {
            goal.status = goal.status.released();
            goal.waits_for_command = false;
        }
    }
}
