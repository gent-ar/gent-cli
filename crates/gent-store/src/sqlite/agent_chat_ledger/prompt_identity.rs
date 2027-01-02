use gent_ports::LedgerError;
use gent_types::{
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptOrigin, Command,
};
use serde_json::json;
use sha2::{Digest, Sha256};

pub(super) fn command_for(prompt: &AgentChatPromptCreate) -> Command {
    Command {
        receipt_id: prompt.receipt_id.clone(),
        idempotency_key: idempotency_key(prompt),
        host_epoch: prompt.host_epoch,
        kind: "agentChatPrompt".into(),
        payload: json!({ "requestId": prompt.request_id, "conversationId": prompt.conversation_id, "disposition": prompt.disposition, "textDigestSha256": digest(&prompt.text), "textByteLen": prompt.text.len(), "attachmentIds": prompt.attachment_ids }),
    }
}

pub(super) fn idempotency_key(prompt: &AgentChatPromptCreate) -> String {
    stable_identity("receipt", &prompt.request_id.0)
}

pub(super) fn stable_identity(kind: &str, request_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-agent-chat-prompt-v1\0");
    digest.update(kind.as_bytes());
    digest.update([0]);
    digest.update(request_id.as_bytes());
    format!("agent-chat-{kind}-{:x}", digest.finalize())
}

pub(super) fn digest(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub(super) const fn disposition(value: AgentChatPromptDisposition) -> &'static str {
    match value {
        AgentChatPromptDisposition::Send => "send",
        AgentChatPromptDisposition::Queue => "queue",
    }
}

pub(in crate::sqlite) fn user_origin(prompt: &AgentChatPromptCreate) -> AgentChatPromptOrigin {
    AgentChatPromptOrigin::User {
        client_request_id: Some(prompt.request_id.0.clone()),
    }
}

pub(super) fn validate(prompt: &AgentChatPromptCreate) -> Result<(), LedgerError> {
    gent_types::validate_tool_source_ids(&prompt.tool_source_ids)
        .map_err(|error| LedgerError::Invariant(error.to_string()))?;
    if prompt.text.len() > gent_types::MAX_PROMPT_BYTES {
        return Err(LedgerError::Rejected(
            gent_types::AgentChatRejection::PromptTooLarge,
        ));
    }
    if [
        &prompt.request_id.0,
        &prompt.receipt_id.0,
        &prompt.conversation_id.0,
    ]
    .into_iter()
    .any(|value| value.trim().is_empty())
        || (prompt.text.is_empty() && prompt.attachment_ids.is_empty())
        || prompt.text.contains('\0')
        || prompt
            .attachment_ids
            .iter()
            .any(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
        || {
            let mut ids = prompt.attachment_ids.clone();
            ids.sort_unstable();
            ids.windows(2).any(|pair| pair[0] == pair[1])
        }
    {
        return Err(LedgerError::Invariant(
            "agent chat prompt identity or text is invalid".into(),
        ));
    }
    Ok(())
}
