use std::time::Duration;

use gent_drivers::{
    PublicProvider,
    launch_spec::{LaunchIntent, arguments},
    message_encoding::encode_codex_handshake,
    public_protocol::account_rate_limits,
};
use gent_types::{AgentChatProvider, ProviderRateLimit};
use serde_json::{Value, json};

use super::StandaloneProviderAuthPort;
use crate::{
    provider_launch_budget::ProviderLaunchError,
    runtime_facade::model_catalog::probe::{ProbeStep, ProviderProbe},
};

const USAGE_TIMEOUT: Duration = Duration::from_secs(9);
const USAGE_REQUEST_ID: u64 = 2;
const CLAUDE_USAGE_REQUEST_ID: &str = "gent-usage";

impl StandaloneProviderAuthPort {
    pub(crate) fn rate_limits(
        &self,
        provider: AgentChatProvider,
    ) -> Result<Vec<ProviderRateLimit>, ProviderLaunchError> {
        let executable = self.executables.executable(provider);
        let provider = match provider {
            AgentChatProvider::Claude => PublicProvider::Claude,
            AgentChatProvider::Codex => PublicProvider::Codex,
            AgentChatProvider::Claurst => {
                return Err("a local model has no usage limits".to_owned().into());
            }
        };
        let name = provider.executable_name();
        ProviderProbe {
            lifecycle_control: self.lifecycle_control.clone(),
            provider,
            executable: executable.ok_or_else(|| format!("{name} is not installed"))?,
            arguments: arguments(name, &LaunchIntent::Start).map_err(|error| error.to_string())?,
            timeout: USAGE_TIMEOUT,
            workspace_root: None,
            home: self.home.clone(),
        }
        .exchange(&usage_request(provider)?, |frame, _| {
            let Some(answer) = usage_answer(provider, frame) else {
                return Ok(ProbeStep::Continue);
            };
            account_rate_limits(provider, answer)
                .map(ProbeStep::Done)
                .ok_or_else(|| format!("{name} reported no usage limits"))
        })
    }
}

fn usage_request(provider: PublicProvider) -> Result<Vec<Vec<u8>>, String> {
    let (mut opening, request) = match provider {
        PublicProvider::Claude => (
            vec![line(
                &json!({"type": "control_request", "request_id": "gent-initialize",
                "request": {"subtype": "initialize"}}),
            )],
            json!({"type": "control_request", "request_id": CLAUDE_USAGE_REQUEST_ID,
                "request": {"subtype": "get_usage", "skip_behaviors": true}}),
        ),
        PublicProvider::Codex => (
            encode_codex_handshake(1).map_err(|error| error.to_string())?,
            json!({"jsonrpc": "2.0", "id": USAGE_REQUEST_ID,
                "method": "account/rateLimits/read", "params": null}),
        ),
    };
    opening.push(line(&request));
    Ok(opening)
}

fn line(frame: &Value) -> Vec<u8> {
    format!("{frame}\n").into_bytes()
}

fn usage_answer(provider: PublicProvider, frame: &Value) -> Option<&Value> {
    let (answered, answer) = match provider {
        PublicProvider::Claude => (
            frame["response"]["request_id"] == CLAUDE_USAGE_REQUEST_ID,
            &frame["response"]["response"],
        ),
        PublicProvider::Codex => (frame["id"] == USAGE_REQUEST_ID, &frame["result"]),
    };
    answered.then_some(answer)
}
