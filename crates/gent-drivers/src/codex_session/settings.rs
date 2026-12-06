use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::phase::CodexSessionPhase;
use super::wire::encode;
use super::{CodexAppServerSession, CodexSessionError, CodexTurnOptions};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexSettingsOutcome {
    Applied,
    NextTurn { message: Option<String> },
}

impl CodexAppServerSession {
    pub(crate) fn update_turn_settings(
        &mut self,
        next: &CodexTurnOptions,
    ) -> Result<Option<Vec<u8>>, CodexSessionError> {
        let live = live_turn(&self.phase);
        let options = turn_options(&mut self.phase).ok_or(CodexSessionError::ThreadNotReady)?;
        options.retarget(next)?;
        let model = options.model().map(str::to_owned);
        let effort = options.effort();
        let Some((thread_id, turn_id)) = live else {
            return Ok(None);
        };
        let request_id = self.take_request_id()?;
        self.settings_requests.insert(request_id);
        encode(&json!({
            "id": request_id,
            "method": "turn/settings/update",
            "params": {"threadId": thread_id, "turnId": turn_id, "model": model, "effort": effort},
        }))
        .map(Some)
    }
}

pub(super) fn outcome(
    requests: &mut BTreeSet<u64>,
    response_id: u64,
    frame: &Value,
) -> Option<CodexSettingsOutcome> {
    if !requests.remove(&response_id) {
        return None;
    }
    if let Some(error) = frame.get("error") {
        return Some(CodexSettingsOutcome::NextTurn {
            message: Some(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_owned),
            ),
        });
    }
    let status = frame
        .get("result")
        .and_then(|result| result.get("status"))
        .and_then(Value::as_str);
    Some(if status == Some("applied") {
        CodexSettingsOutcome::Applied
    } else {
        CodexSettingsOutcome::NextTurn {
            message: Some(format!(
                "Codex did not apply the change to the running turn ({})",
                status.unwrap_or("no status")
            )),
        }
    })
}

fn live_turn(phase: &CodexSessionPhase) -> Option<(String, String)> {
    match phase {
        CodexSessionPhase::Ready {
            thread_id,
            turn_id: Some(turn_id),
            interrupt_request_id: None,
            ..
        } => Some((thread_id.clone(), turn_id.clone())),
        _ => None,
    }
}

fn turn_options(phase: &mut CodexSessionPhase) -> Option<&mut CodexTurnOptions> {
    match phase {
        CodexSessionPhase::Ready { turn_options, .. }
        | CodexSessionPhase::AwaitTurn { turn_options, .. }
        | CodexSessionPhase::AwaitCompaction { turn_options, .. }
        | CodexSessionPhase::AwaitInjection { turn_options, .. }
        | CodexSessionPhase::AwaitThread { turn_options, .. } => Some(turn_options),
        CodexSessionPhase::AwaitInitialize { config, .. } => Some(&mut config.turn_options),
        _ => None,
    }
}
