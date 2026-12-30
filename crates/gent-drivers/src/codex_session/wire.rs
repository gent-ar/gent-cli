//! Bounded Codex request and identity encoding helpers.

use gent_types::SubagentModel;
use serde_json::{Value, json};

use super::{
    CodexSessionConfig, CodexSessionError, CodexTurnEffort, CodexTurnOptions, MAX_NATIVE_ID_BYTES,
    MAX_WORKING_DIRECTORY_BYTES,
};

pub(super) fn validate_config(config: &CodexSessionConfig) -> Result<(), CodexSessionError> {
    optional_bounded(
        config.working_directory.as_deref(),
        MAX_WORKING_DIRECTORY_BYTES,
    )
    .then_some(())
    .ok_or(CodexSessionError::InvalidWorkingDirectory)?;
    optional_bounded(config.resume_thread_id.as_deref(), MAX_NATIVE_ID_BYTES)
        .then_some(())
        .ok_or(CodexSessionError::InvalidThreadId)
}

pub(super) fn thread_request(
    config: CodexSessionConfig,
) -> (&'static str, Value, Option<String>, CodexTurnOptions) {
    let mut params = config
        .working_directory
        .map_or_else(|| json!({}), |cwd| json!({"cwd": cwd}));
    if config.turn_options.is_text_only() {
        super::text_only::restrict(&mut params, config.mcp_servers);
    } else if let Some(mut mcp_servers) = config.mcp_servers {
        if let Some(chat) = mcp_servers
            .get_mut(gent_types::internal_tools::CHAT_SERVER_NAME)
            .and_then(Value::as_object_mut)
        {
            chat.insert(
                "tool_timeout_sec".into(),
                gent_types::internal_tools::CHAT_TOOL_TIMEOUT_SECONDS.into(),
            );
            params["developerInstructions"] =
                Value::String(gent_types::internal_tools::CHAT_INSTRUCTION.into());
        }
        params["config"] = json!({"mcp_servers": mcp_servers});
    }
    if let Some(SubagentModel { model, effort }) = config.turn_options.subagent_model() {
        params["config"]["agents.default_subagent_model"] = model.as_str().into();
        if let Some(effort) = effort {
            params["config"]["agents.default_subagent_reasoning_effort"] =
                CodexTurnEffort::from(*effort).as_str().into();
        }
    }
    if config.turn_options.is_ephemeral() {
        params["ephemeral"] = Value::Bool(true);
    }
    let turn_options = config.turn_options;
    match config.resume_thread_id {
        Some(thread_id) => {
            params["threadId"] = Value::String(thread_id.clone());
            params["excludeTurns"] = Value::Bool(true);
            ("thread/resume", params, Some(thread_id), turn_options)
        }
        None => ("thread/start", params, None, turn_options),
    }
}

pub(super) fn response_id_at(frame: &Value, key: &str) -> Result<String, CodexSessionError> {
    frame
        .get("result")
        .and_then(|result| nested_id(result, key).ok())
        .ok_or(CodexSessionError::MalformedResponse)
}

pub(super) fn nested_id(value: &Value, key: &str) -> Result<String, CodexSessionError> {
    value
        .get(key)
        .and_then(Value::as_object)
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_NATIVE_ID_BYTES)
        .map(str::to_owned)
        .ok_or(CodexSessionError::MalformedResponse)
}

pub(super) fn encode(frame: &Value) -> Result<Vec<u8>, CodexSessionError> {
    let mut frame = frame.clone();
    frame["jsonrpc"] = Value::String("2.0".into());
    let mut encoded = serde_json::to_vec(&frame).map_err(|_| CodexSessionError::Serialization)?;
    encoded.push(b'\n');
    Ok(encoded)
}

fn optional_bounded(value: Option<&str>, maximum: usize) -> bool {
    value.is_none_or(|value| !value.is_empty() && value.len() <= maximum)
}

#[cfg(test)]
mod tests {
    use super::{CodexSessionConfig, CodexTurnOptions, thread_request};
    use gent_types::internal_tools::CHAT_INSTRUCTION;
    use serde_json::{Value, json};

    fn params(resume: bool, mcp_servers: Option<Value>) -> (&'static str, Value) {
        let (method, params, _, _) = thread_request(CodexSessionConfig {
            working_directory: Some("/owned".into()),
            resume_thread_id: resume.then(|| "native-thread".into()),
            turn_options: CodexTurnOptions::summary("model").unwrap(),
            mcp_servers,
        });
        (method, params)
    }

    #[test]
    fn a_thread_with_the_gent_chat_server_is_told_it_can_open_conversations() {
        let servers = json!({"gent-chat": {"command": "gent"}, "other": {"command": "other"}});
        for (resume, method) in [(false, "thread/start"), (true, "thread/resume")] {
            let (actual, params) = params(resume, Some(servers.clone()));
            assert_eq!(actual, method);
            assert_eq!(params["developerInstructions"], CHAT_INSTRUCTION);
            assert_eq!(
                params["config"]["mcp_servers"],
                json!({
                    "gent-chat": {"command": "gent", "tool_timeout_sec": 960},
                    "other": {"command": "other"}
                })
            );
        }
        for servers in [Some(json!({"other": {"command": "other"}})), None] {
            let (_, unscoped) = params(false, servers);
            assert!(unscoped.get("developerInstructions").is_none());
        }
    }

    #[test]
    fn a_default_sub_agent_model_is_thread_configuration_on_start_and_resume() {
        let config = |resume: bool, mcp_servers, subagents| {
            thread_request(CodexSessionConfig {
                working_directory: Some("/owned".into()),
                resume_thread_id: resume.then(|| "native-thread".into()),
                turn_options: CodexTurnOptions::summary("model")
                    .unwrap()
                    .with_subagent_model(subagents),
                mcp_servers,
            })
            .1
        };
        let choice = |effort| {
            Some(gent_types::SubagentModel {
                model: "gpt-6-luna".into(),
                effort,
            })
        };
        for resume in [false, true] {
            assert!(config(resume, None, None).get("config").is_none());
            assert_eq!(
                config(resume, None, choice(None))["config"],
                json!({"agents.default_subagent_model": "gpt-6-luna"})
            );
            assert_eq!(
                config(
                    resume,
                    Some(json!({"other": {"command": "other"}})),
                    choice(Some(gent_types::AgentChatEffort::XHigh))
                )["config"],
                json!({
                    "mcp_servers": {"other": {"command": "other"}},
                    "agents.default_subagent_model": "gpt-6-luna",
                    "agents.default_subagent_reasoning_effort": "xhigh"
                })
            );
        }
    }
}
