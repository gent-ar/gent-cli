use serde_json::{Map, Value, json};

use super::phase::CodexSessionPhase;
use super::wire::encode;
use super::{CodexAppServerSession, CodexSessionConfig, CodexSessionError, CodexSessionIngress};

impl CodexAppServerSession {
    pub(super) fn read_user_config(
        &mut self,
        config: CodexSessionConfig,
    ) -> Result<Vec<u8>, CodexSessionError> {
        let request_id = self.take_request_id()?;
        self.phase = CodexSessionPhase::AwaitUserConfig { request_id, config };
        encode(&json!({
            "id": request_id,
            "method": "config/read",
            "params": {"includeLayers": false}
        }))
    }

    pub(super) fn settle_user_config(
        &mut self,
        mut config: CodexSessionConfig,
        frame: &Value,
    ) -> Result<CodexSessionIngress, CodexSessionError> {
        self.phase = CodexSessionPhase::Failed;
        let user = frame
            .pointer("/result/config")
            .and_then(Value::as_object)
            .ok_or(CodexSessionError::MalformedResponse)?;
        let servers = match user.get("mcp_servers") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(servers)) => servers
                .keys()
                .map(|name| (name.clone(), json!({"enabled": false})))
                .collect(),
            Some(_) => return Err(CodexSessionError::MalformedResponse),
        };
        config.mcp_servers = Some(Value::Object(servers));
        Ok(CodexSessionIngress::Send(vec![self.open_thread(config)?]))
    }
}

pub(super) fn restrict(params: &mut Value, mcp_servers: Option<Value>) {
    params["environments"] = json!([]);
    params["ephemeral"] = Value::Bool(true);
    params["dynamicTools"] = json!([]);
    params["config"] = json!({
        "mcp_servers": mcp_servers,
        "web_search": "disabled",
        "tools.update_plan.enabled": false,
        "features.shell_tool": false,
        "features.unified_exec": false,
        "features.multi_agent": false,
        "features.goals": false,
        "features.apps": false,
        "features.plugins": false,
        "features.view_image": false,
        "features.image_generation": false,
        "features.tool_suggest": false,
        "features.skill_search": false,
        "features.sleep_tool": false,
        "features.hooks": false
    });
}

#[cfg(test)]
#[path = "text_only_tests.rs"]
mod tests;
