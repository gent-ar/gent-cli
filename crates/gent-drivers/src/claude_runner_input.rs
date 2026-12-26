use super::{ClaudeRunStart, ClaudeRunnerError};
use crate::conversation_context_input::{fresh_input_limit, render_fresh_conversation_input};
use crate::launch_spec::LaunchIntent;

pub(super) fn input_frame(
    start: &ClaudeRunStart,
    uuid: &str,
) -> Result<Vec<u8>, ClaudeRunnerError> {
    if start.run_id.trim().is_empty()
        || start.message_id.trim().is_empty()
        || start.prompt.trim().is_empty()
        || (start.fresh_context.is_some() && matches!(start.intent, LaunchIntent::Resume { .. }))
    {
        return Err(ClaudeRunnerError::InvalidPrompt);
    }
    let prompt = match &start.fresh_context {
        Some(context) => render_fresh_conversation_input(
            context,
            &start.prompt,
            fresh_input_limit(&start.prompt),
        )
        .map_err(|_| ClaudeRunnerError::InvalidPrompt)?
        .prompt()
        .to_owned(),
        None => start.prompt.clone(),
    };
    let content = std::iter::once(serde_json::json!({"type":"text","text":prompt}))
        .chain(start.content.clone())
        .collect::<Vec<_>>();
    let mut value = serde_json::json!({"type":"user","message":{"role":"user","content":content},"parent_tool_use_id":null,"uuid":uuid});
    if let LaunchIntent::Resume { session_id } = &start.intent {
        value["session_id"] = serde_json::Value::String(session_id.clone());
    }
    let mut frame = serde_json::to_vec(&value).map_err(|_| ClaudeRunnerError::InvalidPrompt)?;
    frame.push(b'\n');
    Ok(frame)
}

pub(super) fn follow_up_input_frame(
    uuid: &str,
    prompt: &str,
    content: &[serde_json::Value],
) -> Result<Vec<u8>, ClaudeRunnerError> {
    user_frame(prompt, content, uuid, None)
}

pub(super) fn resumed_first_input_frame(
    uuid: &str,
    prompt: &str,
    content: &[serde_json::Value],
    session_id: &str,
) -> Result<Vec<u8>, ClaudeRunnerError> {
    user_frame(prompt, content, uuid, Some(session_id))
}

fn user_frame(
    prompt: &str,
    content: &[serde_json::Value],
    uuid: &str,
    session_id: Option<&str>,
) -> Result<Vec<u8>, ClaudeRunnerError> {
    if prompt.trim().is_empty() {
        return Err(ClaudeRunnerError::InvalidPrompt);
    }
    let content = std::iter::once(serde_json::json!({"type":"text","text":prompt}))
        .chain(content.iter().cloned())
        .collect::<Vec<_>>();
    let mut value = serde_json::json!({"type":"user","message":{"role":"user","content":content},"parent_tool_use_id":null,"uuid":uuid});
    if let Some(session_id) = session_id {
        value["session_id"] = serde_json::Value::String(session_id.into());
    }
    let mut frame = serde_json::to_vec(&value).map_err(|_| ClaudeRunnerError::InvalidPrompt)?;
    frame.push(b'\n');
    Ok(frame)
}

pub(super) fn interrupt_frame(request_id: &str) -> Vec<u8> {
    control_frame(
        request_id,
        serde_json::json!({"subtype": "interrupt", "cancel_queued": true}),
    )
}

pub(super) const WITHDRAW_REQUEST_PREFIX: &str = "gent-withdraw-";

pub(super) fn withdraw_frame(message_uuid: &str) -> Vec<u8> {
    control_frame(
        &format!("{WITHDRAW_REQUEST_PREFIX}{message_uuid}"),
        serde_json::json!({"subtype": "cancel_async_message", "message_uuid": message_uuid}),
    )
}

pub(super) fn stop_task_frame(task_id: &str) -> Vec<u8> {
    control_frame(
        &format!("gent-stop-task-{task_id}"),
        serde_json::json!({"subtype": "stop_task", "task_id": task_id}),
    )
}

pub(super) fn background_frame(tool_use_id: &str) -> Vec<u8> {
    control_frame(
        &format!("gent-background-{tool_use_id}"),
        serde_json::json!({"subtype": "background_tasks", "tool_use_id": tool_use_id}),
    )
}

pub(super) fn control_frame(request_id: &str, request: serde_json::Value) -> Vec<u8> {
    let mut frame = serde_json::json!({
        "type": "control_request",
        "request_id": request_id,
        "request": request,
    })
    .to_string()
    .into_bytes();
    frame.push(b'\n');
    frame
}
