use super::super::{ClaudeRunnerEffect, ClaudeRunnerError, ClaudeStreamRunner, input};
use crate::claude_turn_options::ClaudeTurnOptions;
use crate::supervisor::{ProcessLauncher, ProviderProcess};
use serde_json::Value;

const SELECTION_REQUEST_PREFIX: &str = "gent-selection-";

impl<L, P> ClaudeStreamRunner<L, P>
where
    L: ProcessLauncher<Process = P>,
    P: ProviderProcess,
{
    #[must_use]
    pub fn edited_files(&self, run_id: &str, request_id: &str) -> Vec<String> {
        self.runs.get(run_id).map_or_else(Vec::new, |run| {
            run.permissions.edited_files(request_id).to_vec()
        })
    }

    pub fn apply_selection(
        &mut self,
        run_id: &str,
        settlement_id: &str,
        options: &ClaudeTurnOptions,
    ) -> Result<Vec<String>, ClaudeRunnerError> {
        let run = self
            .runs
            .get_mut(run_id)
            .ok_or(ClaudeRunnerError::NotActive)?;
        let mut request_ids = Vec::new();
        for (kind, request) in options.live_selection_requests() {
            let request_id = format!("{SELECTION_REQUEST_PREFIX}{settlement_id}-{kind}");
            run.process
                .write_frame(&input::control_frame(&request_id, request))?;
            request_ids.push(request_id);
        }
        run.plans_for_review = options.plans_for_review();
        Ok(request_ids)
    }
}

pub(super) fn settled(frame: &Value) -> Option<ClaudeRunnerEffect> {
    if frame.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let response = frame.get("response")?;
    let request_id = response
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|request_id| request_id.starts_with(SELECTION_REQUEST_PREFIX))?;
    let error = (response.get("subtype").and_then(Value::as_str) != Some("success")).then(|| {
        response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Claude refused the selection change")
            .to_owned()
    });
    Some(ClaudeRunnerEffect::SelectionSettled {
        request_id: request_id.to_owned(),
        error,
    })
}
