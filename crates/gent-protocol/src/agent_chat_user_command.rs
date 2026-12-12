use gent_types::{AgentChatConversationId, AgentChatRequestId, Receipt, ReceiptId};
use serde::{Deserialize, Serialize};

pub const AGENT_CHAT_USER_COMMAND_CAPABILITY: &str = "agent-chat-user-command-v1";
pub const MAX_USER_COMMAND_BYTES: usize = 65_536;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatRunUserCommand {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub conversation_id: AgentChatConversationId,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatUserCommandStarted {
    pub request_id: AgentChatRequestId,
    pub receipt: Receipt,
    pub conversation_id: AgentChatConversationId,
    pub command_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatStopUserCommand {
    pub request_id: AgentChatRequestId,
    pub receipt_id: ReceiptId,
    pub conversation_id: AgentChatConversationId,
    pub command_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentChatUserCommandStopRequested {
    pub request_id: AgentChatRequestId,
    pub receipt: Receipt,
    pub conversation_id: AgentChatConversationId,
    pub command_id: String,
}

#[cfg(test)]
mod tests {
    use gent_types::{AgentChatConversationId, AgentChatRequestId, ReceiptId};
    use serde_json::json;

    use super::{AgentChatRunUserCommand, AgentChatStopUserCommand};
    use crate::AgentChatIntentFrame;

    #[test]
    fn run_and_stop_frames_use_their_public_names() {
        let run: AgentChatIntentFrame = serde_json::from_value(json!({
            "type": "runUserCommand",
            "body": {"requestId": "r", "receiptId": "receipt", "conversationId": "c", "command": "git status"}
        }))
        .unwrap();
        assert_eq!(
            run,
            AgentChatIntentFrame::RunUserCommand(AgentChatRunUserCommand {
                request_id: AgentChatRequestId("r".into()),
                receipt_id: ReceiptId("receipt".into()),
                conversation_id: AgentChatConversationId("c".into()),
                command: "git status".into(),
            })
        );
        let stop: AgentChatIntentFrame = serde_json::from_value(json!({
            "type": "stopUserCommand",
            "body": {"requestId": "r", "receiptId": "receipt", "conversationId": "c", "commandId": "receipt"}
        }))
        .unwrap();
        assert_eq!(
            stop,
            AgentChatIntentFrame::StopUserCommand(AgentChatStopUserCommand {
                request_id: AgentChatRequestId("r".into()),
                receipt_id: ReceiptId("receipt".into()),
                conversation_id: AgentChatConversationId("c".into()),
                command_id: "receipt".into(),
            })
        );
    }

    #[test]
    fn a_run_frame_refuses_unknown_fields() {
        assert!(
            serde_json::from_value::<AgentChatIntentFrame>(json!({
                "type": "runUserCommand",
                "body": {"requestId": "r", "receiptId": "receipt", "conversationId": "c", "command": "ls", "cwd": "/"}
            }))
            .is_err()
        );
    }
}
