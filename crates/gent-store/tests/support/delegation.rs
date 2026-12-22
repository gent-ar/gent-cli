use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationDelegationLedger, ConversationLinkLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatProvider, ConversationActivityFact, ConversationLink, HostEpoch, TurnPhase,
    TurnTerminalCause,
};

#[path = "../restart_settlement/support.rs"]
mod turns;
pub use turns::*;

pub const EPOCH: HostEpoch = HostEpoch(1);

pub fn id(name: &str) -> String {
    format!("conversation-{name}")
}

pub fn link(ledger: &SqliteLedger, parent: &str, child: &str, turn: &str) {
    conversation(ledger, child, 1);
    ledger
        .record_conversation_link(
            &ConversationLink {
                parent_conversation_id: id(parent),
                child_conversation_id: id(child),
                label: child.into(),
                created_run_id: format!("run-{parent}"),
                created_turn_id: turn.into(),
                created_at_unix_seconds: 1,
            },
            &[],
            &format!("link-{child}"),
        )
        .unwrap();
}

pub fn arm(ledger: &SqliteLedger, child: &str) {
    let since = ledger.conversation_projection_head().unwrap();
    ledger
        .arm_conversation_wake(&id(child), EPOCH, since)
        .unwrap();
}

pub fn start(ledger: &SqliteLedger, name: &str) {
    let run = format!("run-{name}");
    for saved in ledger
        .read_awaiting_agent_chat_prompts(Some(&run), "", 8)
        .unwrap()
    {
        let message = &saved.message.message_id;
        ledger
            .release_agent_chat_prompt_after_readiness(message, &saved.run_id, EPOCH)
            .unwrap();
        ledger
            .claim_agent_chat_prompt_dispatch("daemon", EPOCH, AgentChatProvider::Codex)
            .unwrap()
            .unwrap();
        ledger
            .begin_agent_chat_prompt_launch(message, "daemon", EPOCH)
            .unwrap();
        ledger
            .confirm_agent_chat_prompt_started(message, "daemon", EPOCH)
            .unwrap();
    }
}

pub fn end(
    ledger: &SqliteLedger,
    name: &str,
    turn: &str,
    phase: TurnPhase,
    cause: Option<TurnTerminalCause>,
) {
    record(
        ledger,
        name,
        turn,
        1,
        vec![ConversationActivityFact::Terminal {
            scope: scope(name, turn, 1),
            phase,
            cause,
        }],
    );
}
