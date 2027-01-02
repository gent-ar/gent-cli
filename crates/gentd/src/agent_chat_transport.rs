use gent_protocol::{
    AGENT_CHAT_INTENTS_CAPABILITY, AGENT_CHAT_PROVIDER_WARM_CAPABILITY,
    AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY, AgentChatIntentFrame,
    conversation_links::{CONVERSATION_LINKS_CAPABILITY, is_conversation_link_frame},
    write_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

#[path = "agent_chat_transport_replies.rs"]
mod replies;
use replies::validate_replies;
#[cfg(test)]
#[path = "targeted_steer_transport_tests.rs"]
mod targeted_steer_tests;
#[cfg(test)]
#[path = "temporary_conversation_transport_tests.rs"]
mod temporary_conversation_tests;

pub(crate) trait IntentPort {
    fn exchange(
        &self,
        request: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError>;
}

impl<R: RuntimeApi> IntentPort for R {
    fn exchange(
        &self,
        request: AgentChatIntentFrame,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        self.agent_chat_intent(request)
    }
}

pub(crate) async fn dispatch<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    if let Some(frame) = waiting_frame(capabilities, raw) {
        return wait_off_thread(stream, runtime, frame).await;
    }
    dispatch_port(stream, runtime, capabilities, raw).await
}

pub(super) fn waiting_frame(
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Option<AgentChatIntentFrame> {
    let frame = serde_json::from_value::<AgentChatIntentFrame>(raw.clone()).ok()?;
    let off_thread = match frame {
        AgentChatIntentFrame::SendPrompt { .. }
        | AgentChatIntentFrame::SendPromptWithTools { .. }
        | AgentChatIntentFrame::QueuePrompt { .. }
        | AgentChatIntentFrame::QueuePromptWithTools { .. }
        | AgentChatIntentFrame::ContinueFromSavedHistory { .. } => capabilities
            .0
            .iter()
            .any(|capability| capability == AGENT_CHAT_INTENTS_CAPABILITY),
        AgentChatIntentFrame::WaitForConversations { .. }
        | AgentChatIntentFrame::SendToConversation { .. }
        | AgentChatIntentFrame::CreateLinkedConversation(_) => {
            supports(capabilities) && links_enabled(capabilities)
        }
        AgentChatIntentFrame::WarmProvider(_) => warm_enabled(capabilities),
        AgentChatIntentFrame::DiscardConversation(_)
        | AgentChatIntentFrame::CarryOverOpenTasks(_) => {
            negotiated(capabilities, AGENT_CHAT_INTENTS_CAPABILITY)
                && negotiated_requirements(&frame)
                    .iter()
                    .all(|(required, _)| negotiated(capabilities, required))
        }
        _ => false,
    };
    off_thread.then_some(frame)
}

fn negotiated(capabilities: &CapabilitySet, required: &str) -> bool {
    capabilities.0.iter().any(|name| name == required)
}

fn warm_enabled(capabilities: &CapabilitySet) -> bool {
    capabilities
        .0
        .iter()
        .any(|capability| capability == AGENT_CHAT_PROVIDER_WARM_CAPABILITY)
}

async fn wait_off_thread<S, R>(
    stream: &mut S,
    runtime: &R,
    request: AgentChatIntentFrame,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let waited = request.clone();
    let result = off_runtime(runtime, move |runtime| runtime.agent_chat_intent(waited)).await?;
    match result {
        Ok(replies) => match validate_replies(&request, &replies) {
            Ok(()) => {
                for reply in replies {
                    write_json_frame(stream, &reply).await?;
                }
            }
            Err(message) => write_error(stream, "invalidAgentChatResponse", message).await?,
        },
        Err(error) => error.write(stream).await?,
    }
    Ok(true)
}

fn links_enabled(capabilities: &CapabilitySet) -> bool {
    capabilities
        .0
        .iter()
        .any(|capability| capability == CONVERSATION_LINKS_CAPABILITY)
}

pub(crate) async fn dispatch_port<S, P>(
    stream: &mut S,
    port: &P,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    P: IntentPort,
{
    if !supports(capabilities) {
        return Ok(false);
    }
    let Ok(request) = serde_json::from_value::<AgentChatIntentFrame>(raw.clone()) else {
        return Ok(false);
    };
    if let Some((_, message)) = negotiated_requirements(&request)
        .iter()
        .find(|(required, _)| !capabilities.0.iter().any(|v| v == required))
    {
        write_error(stream, "unsupportedCapability", message).await?;
        return Ok(true);
    }
    if matches!(request, AgentChatIntentFrame::ImportTranscript { .. })
        && !capabilities
            .0
            .iter()
            .any(|capability| capability == AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY)
    {
        return Ok(false);
    }
    if is_conversation_link_frame(&request) && !links_enabled(capabilities) {
        return Ok(false);
    }
    if matches!(request, AgentChatIntentFrame::WarmProvider(_)) && !warm_enabled(capabilities) {
        return Ok(false);
    }
    if !matches!(request, AgentChatIntentFrame::ImportTranscript { .. })
        && !is_conversation_link_frame(&request)
        && !capabilities
            .0
            .iter()
            .any(|capability| capability == AGENT_CHAT_INTENTS_CAPABILITY)
    {
        return Ok(false);
    }
    if !is_client_request(&request) {
        write_error(
            stream,
            "invalidAgentChatIntent",
            "agent chat response frames are server-only",
        )
        .await?;
        return Ok(true);
    }
    match port.exchange(request.clone()) {
        Ok(replies) => match validate_replies(&request, &replies) {
            Ok(()) => {
                for reply in replies {
                    write_json_frame(stream, &reply).await?;
                }
            }
            Err(message) => write_error(stream, "invalidAgentChatResponse", message).await?,
        },
        Err(error) => error.write(stream).await?,
    }
    Ok(true)
}

fn supports(capabilities: &CapabilitySet) -> bool {
    capabilities.0.iter().any(|capability| {
        capability == AGENT_CHAT_INTENTS_CAPABILITY
            || capability == AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY
            || capability == CONVERSATION_LINKS_CAPABILITY
    })
}

const TURN_BOUND_STEERING: (&str, &str) = (
    gent_protocol::AGENT_CHAT_STEER_TURN_CAPABILITY,
    "turn-bound steering was not negotiated",
);

fn negotiated_requirements(
    request: &AgentChatIntentFrame,
) -> &'static [(&'static str, &'static str)] {
    match request {
        AgentChatIntentFrame::ArchiveConversation { .. } => &[(
            gent_protocol::AGENT_CHAT_ARCHIVE_CAPABILITY,
            "conversation archive was not negotiated",
        )],
        AgentChatIntentFrame::DiscardConversation(_)
        | AgentChatIntentFrame::CreateConversation {
            temporary: true, ..
        } => &[(
            gent_protocol::AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY,
            "temporary conversations were not negotiated",
        )],
        AgentChatIntentFrame::RenameConversation(_) => &[(
            gent_protocol::AGENT_CHAT_RENAME_CAPABILITY,
            "conversation rename was not negotiated",
        )],
        AgentChatIntentFrame::CarryOverOpenTasks(_) => &[(
            gent_protocol::AGENT_CHAT_CARRY_OVER_CAPABILITY,
            "task carry-over was not negotiated",
        )],
        AgentChatIntentFrame::RunUserCommand(_) | AgentChatIntentFrame::StopUserCommand(_) => &[(
            gent_protocol::AGENT_CHAT_USER_COMMAND_CAPABILITY,
            "user commands were not negotiated",
        )],
        AgentChatIntentFrame::SteerPromptForTurn(_) => &[
            (
                gent_protocol::AGENT_CHAT_STEER_ENQUEUE_CAPABILITY,
                "atomic steer enqueue was not negotiated",
            ),
            TURN_BOUND_STEERING,
        ],
        AgentChatIntentFrame::SteerQueuedPromptForTurn { .. } => &[TURN_BOUND_STEERING],
        _ => &[],
    }
}

fn is_client_request(frame: &AgentChatIntentFrame) -> bool {
    matches!(
        frame,
        AgentChatIntentFrame::CreateConversation { .. }
            | AgentChatIntentFrame::CreateWorktreeConversation { .. }
            | AgentChatIntentFrame::ImportTranscript { .. }
            | AgentChatIntentFrame::SendPrompt { .. }
            | AgentChatIntentFrame::QueuePrompt { .. }
            | AgentChatIntentFrame::SendPromptWithTools { .. }
            | AgentChatIntentFrame::QueuePromptWithTools { .. }
            | AgentChatIntentFrame::CancelQueuedPrompt { .. }
            | AgentChatIntentFrame::ArchiveConversation { .. }
            | AgentChatIntentFrame::DiscardConversation(_)
            | AgentChatIntentFrame::RenameConversation(_)
            | AgentChatIntentFrame::CarryOverOpenTasks(_)
            | AgentChatIntentFrame::RunUserCommand(_)
            | AgentChatIntentFrame::StopUserCommand(_)
            | AgentChatIntentFrame::SteerQueuedPrompt { .. }
            | AgentChatIntentFrame::SteerQueuedPromptForTurn { .. }
            | AgentChatIntentFrame::SteerPromptForTurn(_)
            | AgentChatIntentFrame::ContinueFromSavedHistory { .. }
            | AgentChatIntentFrame::SwitchSelection { .. }
            | AgentChatIntentFrame::Interrupt { .. }
            | AgentChatIntentFrame::WarmProvider(_)
            | AgentChatIntentFrame::Decision { .. }
            | AgentChatIntentFrame::Subscribe { .. }
            | AgentChatIntentFrame::ForkConversation { .. }
            | AgentChatIntentFrame::CreateLinkedConversation(_)
            | AgentChatIntentFrame::SendToConversation { .. }
            | AgentChatIntentFrame::WaitForConversations { .. }
            | AgentChatIntentFrame::ListLinkedConversations { .. }
            | AgentChatIntentFrame::ReadConversationHistory(_)
    )
}
