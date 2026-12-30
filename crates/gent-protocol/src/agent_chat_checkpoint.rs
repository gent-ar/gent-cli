use gent_types::{AgentChatCheckpointFileRestore, AgentChatFileCheckpoint};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_CHECKPOINT_CAPABILITY: &str = "agent-chat-checkpoint-v2";
pub const AGENT_CHAT_TURN_DIFF_CAPABILITY: &str = "agent-chat-turn-diff-v1";
pub const AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY: &str = "agent-chat-turn-diff-range-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentChatCheckpointFrame {
    ListCheckpoints {
        request_id: String,
        conversation_id: String,
    },
    Checkpoints {
        request_id: String,
        checkpoints: Vec<AgentChatFileCheckpoint>,
    },
    RestoreCheckpoint {
        request_id: String,
        receipt_id: String,
        conversation_id: String,
        checkpoint_id: String,
        restore_files: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restore_files_confirmation: Option<String>,
    },
    Restored {
        request_id: String,
        conversation_id: String,
        checkpoint_id: String,
        run_id: String,
        visible_through_ordinal: u64,
        file_restore: AgentChatCheckpointFileRestore,
        restored_files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery_checkpoint_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        commands_ran_since: bool,
    },
    RestoreIncomplete {
        request_id: String,
        conversation_id: String,
        checkpoint_id: String,
        restored_files: Vec<String>,
        unrestored_files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery_checkpoint_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        commands_ran_since: bool,
    },
    ReadTurnDiff {
        request_id: String,
        conversation_id: String,
        turn_id: String,
        #[serde(default, skip_serializing_if = "TurnDiffStart::is_turn_start")]
        from: TurnDiffStart,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    TurnDiff {
        request_id: String,
        conversation_id: String,
        turn_id: String,
        text: String,
        truncated: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnDiffStart {
    #[default]
    TurnStart,
    ConversationStart,
}

impl TurnDiffStart {
    #[must_use]
    pub const fn is_turn_start(&self) -> bool {
        matches!(self, Self::TurnStart)
    }
}

impl AgentChatCheckpointFrame {
    #[must_use]
    pub const fn capability(&self) -> &'static str {
        match self {
            Self::ReadTurnDiff {
                from: TurnDiffStart::TurnStart,
                path: None,
                ..
            }
            | Self::TurnDiff { .. } => AGENT_CHAT_TURN_DIFF_CAPABILITY,
            Self::ReadTurnDiff { .. } => AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY,
            _ => AGENT_CHAT_CHECKPOINT_CAPABILITY,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointRestoreBlocked {
    pub blocking_conversation_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum CheckpointRejectionFrame {
    Error {
        code: String,
        message: String,
        checkpoint: CheckpointRestoreBlocked,
    },
}

#[cfg(test)]
mod tests {
    use super::{
        AGENT_CHAT_CHECKPOINT_CAPABILITY, AgentChatCheckpointFrame, CheckpointRejectionFrame,
        CheckpointRestoreBlocked,
    };
    use gent_types::{
        AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, AgentChatConversationId,
        AgentChatFileCheckpoint, AgentChatRunId, WorkspaceFileChange,
    };
    use serde_json::json;

    #[test]
    fn restore_frame_omits_the_confirmation_when_absent() {
        let frame = AgentChatCheckpointFrame::RestoreCheckpoint {
            request_id: "request-1".into(),
            receipt_id: "receipt-1".into(),
            conversation_id: "conversation-1".into(),
            checkpoint_id: "checkpoint-1".into(),
            restore_files: false,
            restore_files_confirmation: None,
        };
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            json!({
                "type": "restoreCheckpoint",
                "body": {
                    "requestId": "request-1", "receiptId": "receipt-1",
                    "conversationId": "conversation-1", "checkpointId": "checkpoint-1",
                    "restoreFiles": false
                }
            })
        );
        assert_eq!(AGENT_CHAT_CHECKPOINT_CAPABILITY, "agent-chat-checkpoint-v2");
    }

    #[test]
    fn listed_and_restored_frames_name_their_file_state() {
        let listed = AgentChatCheckpointFrame::Checkpoints {
            request_id: "request-1".into(),
            checkpoints: vec![AgentChatFileCheckpoint {
                checkpoint_id: "checkpoint-1".into(),
                conversation_id: AgentChatConversationId("conversation-1".into()),
                run_id: AgentChatRunId("run-1".into()),
                turn_id: Some("turn-1".into()),
                boundary: AgentChatCheckpointBoundary::TurnEnd,
                message_ordinal: 2,
                created_at_unix_ms: 7,
                files_available: true,
                changed_files: vec![WorkspaceFileChange {
                    path: "src/lib.rs".into(),
                    added: 3,
                    removed: 1,
                    original_unknown: true,
                }],
                changed_files_truncated: false,
                commands_ran_since: true,
            }],
        };
        assert_eq!(
            serde_json::to_value(&listed).unwrap()["body"]["checkpoints"][0],
            json!({
                "checkpointId": "checkpoint-1", "conversationId": "conversation-1",
                "runId": "run-1", "turnId": "turn-1", "boundary": "turnEnd",
                "messageOrdinal": 2, "createdAtUnixMs": 7, "filesAvailable": true,
                "changedFiles": [{ "path": "src/lib.rs", "added": 3, "removed": 1, "originalUnknown": true }],
                "changedFilesTruncated": false, "commandsRanSince": true
            })
        );
        let restored = AgentChatCheckpointFrame::Restored {
            request_id: "request-2".into(),
            conversation_id: "conversation-1".into(),
            checkpoint_id: "checkpoint-1".into(),
            run_id: "run-2".into(),
            visible_through_ordinal: 2,
            file_restore: AgentChatCheckpointFileRestore::Unavailable,
            restored_files: vec![],
            recovery_checkpoint_id: None,
            commands_ran_since: true,
        };
        assert_eq!(
            serde_json::to_value(&restored).unwrap()["body"]["fileRestore"],
            "unavailable"
        );
        assert_eq!(
            serde_json::to_value(&restored).unwrap()["body"]["commandsRanSince"],
            true
        );
        let incomplete = AgentChatCheckpointFrame::RestoreIncomplete {
            request_id: "request-3".into(),
            conversation_id: "conversation-1".into(),
            checkpoint_id: "checkpoint-1".into(),
            restored_files: vec!["a.rs".into()],
            unrestored_files: vec!["b.rs".into()],
            recovery_checkpoint_id: Some("checkpoint-2".into()),
            commands_ran_since: false,
        };
        assert_eq!(
            serde_json::to_value(&incomplete).unwrap(),
            json!({
                "type": "restoreIncomplete",
                "body": {
                    "requestId": "request-3", "conversationId": "conversation-1",
                    "checkpointId": "checkpoint-1", "restoredFiles": ["a.rs"],
                    "unrestoredFiles": ["b.rs"], "recoveryCheckpointId": "checkpoint-2"
                }
            })
        );
    }

    #[test]
    fn a_blocked_restore_names_the_blocking_conversation_and_still_reads_as_a_plain_error() {
        let frame = CheckpointRejectionFrame::Error {
            code: "checkpointRestoreBlockedByWorkspaceTurn".into(),
            message: "busy".into(),
            checkpoint: CheckpointRestoreBlocked {
                blocking_conversation_id: "conversation-2".into(),
            },
        };
        let wire = serde_json::to_value(&frame).unwrap();
        assert_eq!(
            wire,
            json!({"type": "error", "body": {
                "code": "checkpointRestoreBlockedByWorkspaceTurn",
                "message": "busy",
                "checkpoint": {"blockingConversationId": "conversation-2"}
            }})
        );
        assert!(matches!(
            serde_json::from_value::<crate::WireFrame>(wire).unwrap(),
            crate::WireFrame::Error { code, .. } if code == "checkpointRestoreBlockedByWorkspaceTurn"
        ));
    }

    #[test]
    fn a_turn_diff_names_its_range_only_when_it_is_not_the_whole_turn() {
        let plain = json!({"type": "readTurnDiff", "body": {
            "requestId": "r", "conversationId": "c", "turnId": "t"
        }});
        let frame = serde_json::from_value::<AgentChatCheckpointFrame>(plain.clone()).unwrap();
        assert_eq!(serde_json::to_value(&frame).unwrap(), plain);
        assert_eq!(frame.capability(), "agent-chat-turn-diff-v1");
        let ranged = json!({"type": "readTurnDiff", "body": {
            "requestId": "r", "conversationId": "c", "turnId": "t",
            "from": "conversationStart", "path": "src/lib.rs"
        }});
        let frame = serde_json::from_value::<AgentChatCheckpointFrame>(ranged.clone()).unwrap();
        assert_eq!(serde_json::to_value(&frame).unwrap(), ranged);
        assert_eq!(frame.capability(), "agent-chat-turn-diff-range-v1");
    }

    #[test]
    fn frame_rejects_unknown_fields() {
        let frame = json!({
            "type": "listCheckpoints",
            "body": { "requestId": "request-1", "conversationId": "conversation-1", "extra": true }
        });
        assert!(serde_json::from_value::<AgentChatCheckpointFrame>(frame).is_err());
    }

    #[test]
    fn clients_can_no_longer_supply_file_snapshots() {
        let frame = json!({
            "type": "captureCheckpoint",
            "body": { "requestId": "request-1", "conversationId": "conversation-1" }
        });
        assert!(serde_json::from_value::<AgentChatCheckpointFrame>(frame).is_err());
    }
}
