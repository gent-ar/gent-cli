use clap::Args;
use gent_protocol::{AgentChatIntentFrame, AgentChatRename};
use gent_types::AgentChatConversationId;

#[derive(Debug, Args)]
pub(crate) struct RenameArgs {
    #[arg(long = "conversation-id", help = "Conversation to rename")]
    pub(crate) conversation: String,
    #[arg(
        long,
        help = "Name to keep; leave it out to return to the automatic title"
    )]
    pub(crate) title: Option<String>,
    #[arg(
        long = "request-id",
        help = "Client request id used to correlate the reply"
    )]
    pub(crate) request: Option<String>,
    #[arg(
        long = "receipt-id",
        help = "Receipt id; reuse it to retry the same rename safely"
    )]
    pub(crate) receipt: Option<String>,
}

pub(crate) fn frame(args: RenameArgs) -> AgentChatIntentFrame {
    AgentChatIntentFrame::RenameConversation(AgentChatRename {
        request_id: super::request_id(args.request),
        receipt_id: super::receipt_id(args.receipt),
        conversation_id: AgentChatConversationId(args.conversation),
        title: args.title,
    })
}
