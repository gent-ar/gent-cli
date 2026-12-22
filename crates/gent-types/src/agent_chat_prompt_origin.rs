use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentChatPromptOrigin {
    User {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_request_id: Option<String>,
    },
    GoalContinuation {
        goal_id: String,
        continues_after_ordinal: u64,
    },
    UsageLimitResume {
        resumes_turn_id: String,
    },
    LinkedCompletion {
        conversation_ids: Vec<String>,
    },
}

impl AgentChatPromptOrigin {
    #[must_use]
    pub fn goal_id(&self) -> Option<&str> {
        match self {
            Self::User { .. } | Self::UsageLimitResume { .. } | Self::LinkedCompletion { .. } => {
                None
            }
            Self::GoalContinuation { goal_id, .. } => Some(goal_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::AgentChatPromptOrigin;

    #[test]
    fn prompt_origin_is_a_kind_tagged_value() {
        assert_eq!(
            serde_json::to_value(AgentChatPromptOrigin::User {
                client_request_id: None,
            })
            .unwrap(),
            json!({"kind": "user"})
        );
        let user = AgentChatPromptOrigin::User {
            client_request_id: Some("request-1".into()),
        };
        assert_eq!(
            serde_json::to_value(&user).unwrap(),
            json!({"kind": "user", "clientRequestId": "request-1"})
        );
        assert_eq!(
            serde_json::from_value::<AgentChatPromptOrigin>(json!({"kind": "user"})).unwrap(),
            AgentChatPromptOrigin::User {
                client_request_id: None,
            }
        );
        let continuation = AgentChatPromptOrigin::GoalContinuation {
            goal_id: "goal-1".into(),
            continues_after_ordinal: 7,
        };
        assert_eq!(
            serde_json::to_value(&continuation).unwrap(),
            json!({"kind": "goalContinuation", "goalId": "goal-1", "continuesAfterOrdinal": 7})
        );
        assert_eq!(continuation.goal_id(), Some("goal-1"));
        assert_eq!(user.goal_id(), None);
        let completion = AgentChatPromptOrigin::LinkedCompletion {
            conversation_ids: vec!["conversation-1".into()],
        };
        assert_eq!(
            serde_json::to_value(&completion).unwrap(),
            json!({"kind": "linkedCompletion", "conversationIds": ["conversation-1"]})
        );
        assert_eq!(completion.goal_id(), None);
    }
}
