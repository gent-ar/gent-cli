use gent_ports::AgentChatCheckpointLedger;
use gent_types::{
    AgentChatCheckpointBoundary, ConversationActivityFact, ConversationActivityScope, HostEpoch,
    ReceiptId, ToolActivity, ToolPhase,
};

use super::{capture, conversation, prompt_turn};

#[test]
fn a_checkpoint_says_whether_a_shell_command_was_called_after_it() {
    let (ledger, conversation) = conversation();
    let turn = prompt_turn(&ledger, &conversation, 1);
    let mut position = 0;
    let mut save = || {
        position += 1;
        let capture = capture(
            &conversation,
            &turn,
            AgentChatCheckpointBoundary::TurnEnd,
            position,
        );
        ledger.save_turn_checkpoint(&capture, 50).unwrap()
    };
    let call = |tool_name: &str| {
        crate::sqlite::agent_chat_queue_activity::append_activity(
            &ledger.lock().unwrap(),
            format!("call:{tool_name}"),
            ReceiptId(format!("call:{tool_name}")),
            "agentChatQueueActivity",
            ConversationActivityFact::ToolActivity {
                scope: ConversationActivityScope {
                    conversation_id: conversation.0.clone(),
                    run_id: "root".into(),
                    turn_id: turn.clone(),
                    host_epoch: HostEpoch(1),
                    cursor: 0,
                },
                activity: ToolActivity {
                    tool_use_id: tool_name.into(),
                    tool_name: tool_name.into(),
                    phase: ToolPhase::Started,
                    input: None,
                    output_digest: None,
                    parent_tool_use_id: None,
                },
            },
        )
        .unwrap();
    };
    let ran = || -> Vec<bool> {
        let listed = ledger.list_file_checkpoints(&conversation.0).unwrap();
        for checkpoint in &listed {
            assert_eq!(
                ledger
                    .commands_ran_since(&checkpoint.checkpoint_id)
                    .unwrap(),
                checkpoint.commands_ran_since
            );
        }
        listed
            .iter()
            .map(|saved| saved.commands_ran_since)
            .collect()
    };
    save();
    call("Edit");
    assert_eq!(ran(), [false]);
    call("PowerShell");
    save();
    assert_eq!(ran(), [false, true]);
    call("commandExecution");
    save();
    assert_eq!(ran(), [false, true, true]);
}
