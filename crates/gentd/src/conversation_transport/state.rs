use gent_ports::{ConversationStateLedger, LedgerError, ProviderUsageLedger};
use gent_protocol::{ConversationStateFrame, write_json_frame};
use gent_store::SqliteLedger;
use gent_types::{CapabilitySet, HostEpoch};
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{agent_chat_intent_error::AgentChatIntentError, api::RuntimeApi};

pub(crate) mod clock;

pub(crate) type StateReply = Result<ConversationStateFrame, AgentChatIntentError>;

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
    let Ok(frame) = serde_json::from_value::<ConversationStateFrame>(raw.clone()) else {
        return Ok(false);
    };
    let negotiated = frame
        .required_capability()
        .is_some_and(|required| capabilities.0.iter().any(|item| item == required));
    if !negotiated {
        return Ok(false);
    }
    match runtime.conversation_state(frame) {
        Ok(reply) => write_json_frame(stream, &reply).await?,
        Err(error) => error.write(stream).await?,
    }
    Ok(true)
}

pub(crate) fn exchange(
    ledger: &SqliteLedger,
    host_epoch: HostEpoch,
    frame: ConversationStateFrame,
) -> StateReply {
    reply(ledger, host_epoch, frame)
        .map_err(gent_runtime::RuntimeError::Ledger)?
        .ok_or_else(|| "conversation state response frames are server-only".into())
}

fn reply(
    ledger: &SqliteLedger,
    host_epoch: HostEpoch,
    frame: ConversationStateFrame,
) -> Result<Option<ConversationStateFrame>, LedgerError> {
    Ok(Some(match frame {
        ConversationStateFrame::ChangeConversationState {
            request_id,
            receipt_id,
            conversation_id,
            change,
        } => {
            let (receipt, state) = ledger.change_conversation_state(
                &receipt_id,
                host_epoch,
                &conversation_id,
                &change,
                crate::startup::unix_millis(),
            )?;
            ConversationStateFrame::ConversationStateChanged {
                request_id,
                receipt,
                conversation_id,
                state,
            }
        }
        ConversationStateFrame::VisitConversation {
            request_id,
            conversation_id,
            through_cursor,
            opened,
        } => {
            let state =
                ledger.visit_conversation(host_epoch, &conversation_id, through_cursor, opened)?;
            ConversationStateFrame::ConversationVisited {
                request_id,
                conversation_id,
                state,
            }
        }
        ConversationStateFrame::ReadProviderUsage { request_id } => {
            ConversationStateFrame::ProviderUsage {
                request_id,
                providers: ledger.provider_usage()?,
            }
        }
        ConversationStateFrame::ConversationStateChanged { .. }
        | ConversationStateFrame::ConversationVisited { .. }
        | ConversationStateFrame::ProviderUsage { .. } => return Ok(None),
    }))
}

#[cfg(test)]
mod tests;
