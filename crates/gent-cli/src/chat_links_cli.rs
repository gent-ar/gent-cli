use std::path::PathBuf;

use gent_protocol::{
    AgentChatIntentFrame,
    conversation_links::{
        CONVERSATION_LINKS_CAPABILITY, ConversationHistoryRead, LinkedConversationCreate,
    },
    write_json_frame,
};
use gent_types::conversation_delegation::LinkedConversationIsolation;
use gent_types::{
    AgentChatConversationId, AgentChatProvider, AgentChatRequestId, AwaitedConversation,
    DurableTurnPhase, LinkedConversations, ReceiptId, conversation_names::qualified_name,
};
use serde_json::Value;

use crate::{
    cli_error::CliError,
    local_ipc::{LocalStream, connect_and_negotiate},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CallerConversation(pub(crate) String);

pub(crate) struct NewChat {
    pub(crate) label: String,
    pub(crate) prompt: Option<String>,
    pub(crate) workspace_path: Option<String>,
    pub(crate) provider: Option<AgentChatProvider>,
    pub(crate) model: Option<String>,
    pub(crate) isolation: LinkedConversationIsolation,
}

pub(crate) async fn create(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
    chat: NewChat,
    wake_parent: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let create = LinkedConversationCreate {
        wake_parent,
        ..creation(caller, chat)
    };
    let request = AgentChatIntentFrame::CreateLinkedConversation(create);
    exchange(data_dir, no_autostart, request).await
}

pub(crate) async fn run(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
    chat: NewChat,
    wait_seconds: u32,
) -> Result<Value, Box<dyn std::error::Error>> {
    let label = chat.label.clone();
    let request = AgentChatIntentFrame::CreateLinkedConversation(LinkedConversationCreate {
        wait_seconds: Some(wait_seconds),
        ..creation(caller, chat)
    });
    answer(label, &exchange(data_dir, no_autostart, request).await?)
}

fn answer(label: String, reply: &Value) -> Result<Value, Box<dyn std::error::Error>> {
    let awaited: AwaitedConversation = serde_json::from_value(reply["awaited"].clone())
        .map_err(|_| "gentd did not wait for the sub-agent; update gentd")?;
    let target = &awaited.result.target;
    let mut answer = serde_json::json!({
        "conversationId": target.conversation_id,
        "label": label,
        "phase": target.phase,
        "answer": awaited.result.reply,
        "timedOut": awaited.timed_out,
        "messageWaiting": awaited.message_waiting,
    });
    if target.is_settled() && target.phase != Some(DurableTurnPhase::Completed) {
        let code = match target.phase {
            Some(DurableTurnPhase::Failed) => "conversationRunFailed",
            _ => "conversationRunInterrupted",
        };
        answer["error"] = serde_json::json!({
            "code": code,
            "message": "the sub-agent did not complete its task; open its chat for details",
        });
    }
    Ok(answer)
}

fn creation(caller: &CallerConversation, chat: NewChat) -> LinkedConversationCreate {
    let request_id = request_id();
    LinkedConversationCreate {
        workspace_path: chat.workspace_path,
        provider: chat.provider,
        model: chat.model,
        prompt: chat.prompt,
        isolation: chat.isolation,
        ..LinkedConversationCreate::new(
            AgentChatRequestId(request_id.clone()),
            ReceiptId(format!("chat-create-{request_id}")),
            AgentChatConversationId(caller.0.clone()),
            chat.label,
        )
    }
}

pub(crate) async fn send(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
    target: String,
    message: String,
) -> Result<Value, Box<dyn std::error::Error>> {
    let thread = list(data_dir.clone(), no_autostart, caller).await?;
    let target_conversation_id = addressed(&serde_json::from_value(thread)?, target)?;
    let request_id = request_id();
    exchange(
        data_dir,
        no_autostart,
        AgentChatIntentFrame::SendToConversation {
            receipt_id: ReceiptId(format!("chat-send-{request_id}")),
            request_id: AgentChatRequestId(request_id),
            from_conversation_id: AgentChatConversationId(caller.0.clone()),
            target_conversation_id: AgentChatConversationId(target_conversation_id),
            message,
        },
    )
    .await
}

pub(crate) async fn wait(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
    targets: Vec<String>,
    timeout_seconds: u32,
) -> Result<Value, Box<dyn std::error::Error>> {
    let thread = serde_json::from_value(list(data_dir.clone(), no_autostart, caller).await?)?;
    let conversation_ids = targets
        .into_iter()
        .map(|target| addressed(&thread, target).map(AgentChatConversationId))
        .collect::<Result<Vec<_>, _>>()?;
    exchange(
        data_dir,
        no_autostart,
        AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId(request_id()),
            from_conversation_id: AgentChatConversationId(caller.0.clone()),
            conversation_ids,
            timeout_seconds,
        },
    )
    .await
}

fn addressed(thread: &LinkedConversations, target: String) -> Result<String, CliError> {
    let answers_to = |id: &str, name: Option<&str>| {
        id != target
            && name.is_some_and(|name| name == target || name == qualified_name(&target, id))
    };
    let linked: Vec<_> = thread
        .parent
        .iter()
        .chain(&thread.children)
        .filter(|chat| answers_to(&chat.conversation_id, chat.name.as_deref()))
        .collect();
    let peers = thread
        .workspace_peers
        .iter()
        .filter(|peer| answers_to(&peer.conversation_id, peer.name.as_deref()))
        .count();
    match (linked.as_slice(), peers) {
        ([], 0) => Ok(target),
        ([chat], 0) => Ok(chat.conversation_id.clone()),
        ([], _) => Err(CliError::daemon(
            "conversationNotLinked",
            format!("`{target}` is another chat of this workspace, not one linked to this chat"),
        )),
        _ => Err(CliError::daemon(
            "conversationNameAmbiguous",
            format!("several chats are named `{target}`; use a name or id from gent_chat_list"),
        )),
    }
}

pub(crate) async fn list(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
) -> Result<Value, Box<dyn std::error::Error>> {
    exchange(
        data_dir,
        no_autostart,
        AgentChatIntentFrame::ListLinkedConversations {
            request_id: AgentChatRequestId(request_id()),
            conversation_id: AgentChatConversationId(caller.0.clone()),
        },
    )
    .await
}

pub(crate) async fn history(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    caller: &CallerConversation,
    target_conversation_id: Option<String>,
    before_ordinal: Option<u64>,
    max_bytes: Option<u32>,
) -> Result<Value, Box<dyn std::error::Error>> {
    exchange(
        data_dir,
        no_autostart,
        AgentChatIntentFrame::ReadConversationHistory(ConversationHistoryRead {
            request_id: AgentChatRequestId(request_id()),
            from_conversation_id: AgentChatConversationId(caller.0.clone()),
            target_conversation_id: target_conversation_id.map(AgentChatConversationId),
            before_ordinal,
            max_bytes,
        }),
    )
    .await
}

async fn exchange(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    request: AgentChatIntentFrame,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (mut stream, capabilities) = connect_and_negotiate(data_dir, no_autostart).await?;
    capabilities
        .0
        .iter()
        .any(|item| item == CONVERSATION_LINKS_CAPABILITY)
        .then_some(())
        .ok_or("conversation links are unavailable from this gentd; no conversation was changed")?;
    reply(&mut stream, request).await
}

async fn reply(
    stream: &mut LocalStream,
    request: AgentChatIntentFrame,
) -> Result<Value, Box<dyn std::error::Error>> {
    write_json_frame(stream, &request).await?;
    let raw: Value = crate::local_ipc::read_reply(stream).await?;
    let response: AgentChatIntentFrame = serde_json::from_value(raw.clone())
        .map_err(|_| "gentd did not return a conversation link response")?;
    match response {
        AgentChatIntentFrame::LinkedConversationCreated {
            conversation_id,
            label,
            awaited,
            ..
        } => Ok(match awaited {
            Some(awaited) => serde_json::json!({ "awaited": awaited }),
            None => serde_json::json!({
                "conversationId": conversation_id.0,
                "label": label,
                "openable": true,
            }),
        }),
        AgentChatIntentFrame::ConversationMessageDelivered {
            target_conversation_id,
            delivery,
            message_id,
            ..
        } => Ok(serde_json::json!({
            "conversationId": target_conversation_id.0,
            "delivery": delivery,
            "messageId": message_id,
        })),
        AgentChatIntentFrame::ConversationWaitSettled {
            results,
            timed_out,
            message_waiting,
            ..
        } => Ok(serde_json::json!({
            "results": results,
            "timedOut": timed_out,
            "messageWaiting": message_waiting,
        })),
        AgentChatIntentFrame::ConversationLinks { links, .. } => Ok(serde_json::json!(links)),
        AgentChatIntentFrame::ConversationHistory(history) => Ok(serde_json::json!(history.page)),
        _ => Err("gentd returned a conversation link response with a different identity".into()),
    }
}

fn request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
#[path = "chat_links_cli_tests.rs"]
mod tests;
