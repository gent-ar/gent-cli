use clap::Args;
use gent_protocol::{AgentChatCarryOver, AgentChatIntentFrame};
use gent_types::AgentChatConversationId;

#[derive(Debug, Args)]
pub(crate) struct CarryOverArgs {
    #[arg(
        long = "conversation-id",
        help = "Stopped conversation whose open tasks move"
    )]
    pub(crate) conversation: String,
    #[arg(
        long = "request-id",
        help = "Client request id used to correlate the reply"
    )]
    pub(crate) request: Option<String>,
    #[arg(
        long = "receipt-id",
        help = "Receipt id; reuse it to retry the same carry-over safely"
    )]
    pub(crate) receipt: Option<String>,
}

pub(crate) fn frame(args: CarryOverArgs) -> AgentChatIntentFrame {
    AgentChatIntentFrame::CarryOverOpenTasks(AgentChatCarryOver {
        request_id: super::request_id(args.request),
        receipt_id: super::receipt_id(args.receipt),
        source_conversation_id: AgentChatConversationId(args.conversation),
    })
}
