use serde::{Deserialize, Serialize};

use crate::{DurableTurnPhase, NormalizedTranscriptKind};

pub const MAX_RUNNING_LINKED_CONVERSATIONS: usize = 8;
pub const MAX_CONVERSATION_HISTORY_BYTES: u32 = 32 * 1024;
pub const MIN_CONVERSATION_HISTORY_BYTES: u32 = 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkedConversationIsolation {
    #[default]
    Shared,
    Worktree,
}

impl LinkedConversationIsolation {
    #[must_use]
    pub fn is_shared(&self) -> bool {
        *self == Self::Shared
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHistoryEntry {
    pub ordinal: u64,
    pub kind: NormalizedTranscriptKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationHistoryPage {
    pub conversation_id: String,
    pub entries: Vec<ConversationHistoryEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_before_ordinal: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettledDelegation {
    pub conversation_id: String,
    pub label: String,
    pub phase: DurableTurnPhase,
}

#[must_use]
pub fn delegation_wake_text(settled: &[SettledDelegation]) -> String {
    let finished = settled
        .iter()
        .map(|child| {
            let phase = match child.phase {
                DurableTurnPhase::Completed => "completed",
                DurableTurnPhase::Failed => "failed",
                _ => "interrupted",
            };
            let label = child.label.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("- \"{label}\" ({}): {phase}", child.conversation_id)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "[Gent] This message was sent by Gent, not by the user. Sub-agents you started have \
         finished:\n{finished}\nRead their answers with one gent_chat_wait call naming these \
         conversationIds; it returns at once. gent_chat_list shows any that are still working: do \
         not poll them, Gent sends another message when they finish."
    )
}

#[cfg(test)]
mod tests {
    use super::{LinkedConversationIsolation, SettledDelegation, delegation_wake_text};
    use crate::DurableTurnPhase;

    #[test]
    fn a_wake_names_each_finished_child_on_one_line_and_says_how_to_read_it() {
        let text = delegation_wake_text(&[
            SettledDelegation {
                conversation_id: "conversation-1".into(),
                label: "build\nthe parser".into(),
                phase: DurableTurnPhase::Completed,
            },
            SettledDelegation {
                conversation_id: "conversation-2".into(),
                label: "review".into(),
                phase: DurableTurnPhase::Failed,
            },
        ]);
        assert!(text.contains("- \"build the parser\" (conversation-1): completed\n"));
        assert!(text.contains("- \"review\" (conversation-2): failed\n"));
        assert!(text.contains("gent_chat_wait") && text.contains("gent_chat_list"));
        assert!(text.contains("not by the user"));
    }

    #[test]
    fn isolation_is_a_closed_choice_that_defaults_to_the_shared_workspace() {
        assert!(LinkedConversationIsolation::default().is_shared());
        assert_eq!(
            serde_json::to_value(LinkedConversationIsolation::Worktree).unwrap(),
            "worktree"
        );
        assert!(serde_json::from_str::<LinkedConversationIsolation>("\"container\"").is_err());
    }
}
