use serde_json::Value;

use super::ClaudeRunnerEffect;

#[derive(Debug, Default)]
pub(super) struct WrittenMessages {
    written: Vec<Written>,
    idle: bool,
}

#[derive(Debug)]
struct Written {
    uuid: String,
    message_id: String,
    joins: bool,
    started: bool,
    withdrawing: bool,
}

pub(super) fn fresh_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl WrittenMessages {
    pub(super) fn written(&mut self, uuid: String, message_id: &str) {
        self.record(uuid, message_id, false);
    }

    pub(super) fn joined(&mut self, uuid: String, message_id: &str) {
        self.record(uuid, message_id, true);
    }

    fn record(&mut self, uuid: String, message_id: &str, joins: bool) {
        self.written.push(Written {
            uuid,
            message_id: message_id.into(),
            joins,
            started: false,
            withdrawing: false,
        });
    }

    pub(super) fn waiting_to_join(&self) -> bool {
        self.written
            .iter()
            .any(|written| written.joins && !written.started && !written.withdrawing)
    }

    pub(super) fn withdraw(&mut self, message_id: &str) -> Option<String> {
        let written = self.written.iter_mut().find(|written| {
            written.message_id == message_id && !written.started && !written.withdrawing
        })?;
        written.withdrawing = true;
        Some(written.uuid.clone())
    }

    pub(super) fn session(&mut self, idle: bool) -> Vec<String> {
        self.idle = idle;
        self.written
            .iter()
            .filter(|written| idle && written.joins && !written.started)
            .map(|written| written.uuid.clone())
            .collect()
    }

    pub(super) fn withdrawal(&mut self, frame: &Value) -> Option<Vec<ClaudeRunnerEffect>> {
        if frame.get("type").and_then(Value::as_str) != Some("control_response") {
            return None;
        }
        let uuid = frame
            .pointer("/response/request_id")
            .and_then(Value::as_str)?
            .strip_prefix(super::input::WITHDRAW_REQUEST_PREFIX)?;
        let returned = frame.pointer("/response/response/cancelled") == Some(&Value::Bool(true));
        Some(if self.idle && !returned {
            self.lifecycle(Some(&uuid.into()), "cancelled")
        } else {
            Vec::new()
        })
    }

    pub(super) fn lifecycle(
        &mut self,
        uuid: Option<&Value>,
        state: &str,
    ) -> Vec<ClaudeRunnerEffect> {
        let Some(index) = uuid.and_then(Value::as_str).and_then(|uuid| {
            self.written
                .iter()
                .position(|written| written.uuid == uuid && !written.started)
        }) else {
            return Vec::new();
        };
        match state {
            "started" => self.written[..=index]
                .iter_mut()
                .filter(|written| !written.started)
                .map(|written| {
                    written.started = true;
                    ClaudeRunnerEffect::MessageStarted {
                        message_id: written.message_id.clone(),
                    }
                })
                .collect(),
            "cancelled" => vec![ClaudeRunnerEffect::MessageCancelled {
                message_id: self.written.remove(index).message_id,
            }],
            _ => Vec::new(),
        }
    }

    pub(super) fn turn_started(&self, frame: &Value) -> Vec<ClaudeRunnerEffect> {
        let init = frame.get("type").and_then(Value::as_str) == Some("system")
            && frame.get("subtype").and_then(Value::as_str) == Some("init");
        if init && !self.written.iter().any(|written| written.started) {
            return vec![ClaudeRunnerEffect::ContinuationStarted];
        }
        Vec::new()
    }

    pub(super) fn result(&mut self, frame: &Value) -> Vec<ClaudeRunnerEffect> {
        let listed = frame
            .get("user_message_uuids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        let mut effects = listed
            .flat_map(|uuid| self.lifecycle(Some(uuid), "started"))
            .collect::<Vec<_>>();
        let (consumed, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.written)
            .into_iter()
            .partition(|written| written.started);
        self.written = waiting;
        effects.push(ClaudeRunnerEffect::TurnResult {
            message_ids: consumed
                .into_iter()
                .map(|written| written.message_id)
                .collect(),
            continuation: frame.pointer("/origin/kind").and_then(Value::as_str)
                == Some("task-notification"),
        });
        effects
    }
}

#[cfg(test)]
#[path = "claude_runner_messages_tests.rs"]
mod tests;
