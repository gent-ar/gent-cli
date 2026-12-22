use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gent_drivers::buffering::BufferPolicy;
use gent_drivers::claude_runner::{ClaudeRunStart, ClaudeRunnerEffect, ClaudeStreamRunner};
use gent_drivers::claude_turn_options::ClaudeTurnOptions;
use gent_drivers::interrupt::{ProcessTreeControl, ProcessTreeError, ProcessTreeSignal};
use gent_drivers::lock::capture;
use gent_drivers::supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess, SupervisorError};
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection, SandboxWorkspaceAccess,
};
use serde_json::{Value, json};

#[derive(Default)]
struct State {
    output: Mutex<VecDeque<Vec<u8>>>,
    writes: Mutex<Vec<Vec<u8>>>,
}
#[derive(Clone)]
struct Process(Arc<State>);
impl ProcessTreeControl for Process {
    fn signal_tree(&self, _: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
        Ok(())
    }
}
impl ProviderProcess for Process {
    fn write_frame(&self, frame: &[u8]) -> Result<(), ProcessTreeError> {
        self.0.writes.lock().unwrap().push(frame.into());
        Ok(())
    }
    fn close_stdin(&self) -> Result<(), ProcessTreeError> {
        Ok(())
    }
    fn next_stdout_chunk(&self) -> Result<Option<Vec<u8>>, ProcessTreeError> {
        Ok(self.0.output.lock().unwrap().pop_front())
    }
}
struct Launcher(Arc<State>);
impl ProcessLauncher for Launcher {
    type Process = Process;
    fn launch(&self, _: &ProviderLaunch) -> Result<Process, SupervisorError> {
        Ok(Process(Arc::clone(&self.0)))
    }
}
fn options(model: &str, effort: AgentChatEffort, mode: AgentChatMode) -> ClaudeTurnOptions {
    ClaudeTurnOptions::from_selection(&AgentChatSelection {
        provider: AgentChatProvider::Claude,
        model: model.into(),
        effort,
        mode,
    })
    .unwrap()
}

fn runner(root: &Path, state: &Arc<State>) -> ClaudeStreamRunner<Launcher, Process> {
    let executable = root.join("claude");
    std::fs::write(&executable, "test executable").unwrap();
    let mut runner = ClaudeStreamRunner::new(
        Launcher(Arc::clone(state)),
        BufferPolicy::new(2, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner
        .start(ClaudeRunStart {
            home: gent_drivers::ProviderHome::Default,
            run_id: "run-1".into(),
            message_id: "message-1".into(),
            lock: capture("claude", &executable, "2.1.0", "entry").unwrap(),
            prompt: "hello".into(),
            content: Vec::new(),
            turn_options: options("haiku", AgentChatEffort::Low, AgentChatMode::Ask),
            fresh_context: None,
            intent: gent_drivers::LaunchIntent::Start,
            workspace_root: root.to_path_buf(),
            workspace_access: SandboxWorkspaceAccess::ReadOnly,
            mcp_config: None,
        })
        .unwrap();
    runner
}

fn written(state: &State, count: usize) -> Vec<Value> {
    let writes = state.writes.lock().unwrap();
    writes[writes.len() - count..]
        .iter()
        .map(|frame| serde_json::from_slice(frame).unwrap())
        .collect()
}

#[test]
fn a_live_selection_change_sets_model_effort_settings_and_mode_on_the_running_claude_process() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    let ids = runner
        .apply_selection(
            "run-1",
            "s1",
            &options("sonnet", AgentChatEffort::High, AgentChatMode::Plan),
        )
        .unwrap();
    assert_eq!(
        ids,
        [
            "gent-selection-s1-model",
            "gent-selection-s1-settings",
            "gent-selection-s1-mode"
        ]
    );
    assert_eq!(
        written(&state, 3),
        [
            json!({"type": "control_request", "request_id": "gent-selection-s1-model",
                "request": {"subtype": "set_model", "model": "sonnet"}}),
            json!({"type": "control_request", "request_id": "gent-selection-s1-settings",
                "request": {"subtype": "apply_flag_settings", "settings": {
                    "permissions": {"ask": ["Bash", "PowerShell"]},
                    "sandbox": {"autoAllowBashIfSandboxed": false},
                    "effortLevel": "high"}}}),
            json!({"type": "control_request", "request_id": "gent-selection-s1-mode",
                "request": {"subtype": "set_permission_mode", "mode": "plan"}}),
        ]
    );
}

#[test]
fn only_gent_selection_responses_settle_and_an_error_carries_claude_text() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(
        concat!(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"permission-7","response":{}}}"#, "
",
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"gent-selection-s1-model","response":{"model":"claude-sonnet"}}}"#, "
",
            r#"{"type":"control_response","response":{"subtype":"error","request_id":"gent-selection-s1-mode","error":"Model 'x' not found"}}"#, "
",
        )
        .as_bytes()
        .to_vec(),
    );
    let settled = runner
        .poll("run-1")
        .unwrap()
        .unwrap()
        .into_iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::SelectionSettled { request_id, error } => Some((request_id, error)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        settled,
        [
            ("gent-selection-s1-model".to_owned(), None),
            (
                "gent-selection-s1-mode".to_owned(),
                Some("Model 'x' not found".to_owned())
            ),
        ]
    );
}

#[test]
fn a_selection_without_a_chat_mode_has_no_live_request() {
    assert!(
        ClaudeTurnOptions::summary("haiku")
            .unwrap()
            .live_selection_requests()
            .is_empty()
    );
}
