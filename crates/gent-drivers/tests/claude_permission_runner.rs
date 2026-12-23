use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gent_drivers::buffering::BufferPolicy;
use gent_drivers::claude_control::{ClaudePermissionBehavior, ClaudePermissionRequest};
use gent_drivers::claude_runner::{ClaudeRunStart, ClaudeRunnerEffect, ClaudeStreamRunner};
use gent_drivers::claude_turn_options::ClaudeTurnOptions;
use gent_drivers::interrupt::{ProcessTreeControl, ProcessTreeError, ProcessTreeSignal};
use gent_drivers::lock::capture;
use gent_drivers::public_protocol::PublicWireFact;
use gent_drivers::supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess, SupervisorError};
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection,
    NormalizedLifecycleSignal, NormalizedProviderEvent, SandboxWorkspaceAccess, ToolPhase,
};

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
fn start(root: &Path) -> ClaudeRunStart {
    let executable = root.join("claude");
    std::fs::write(&executable, "test executable").unwrap();
    ClaudeRunStart {
        home: gent_drivers::ProviderHome::Default,
        run_id: "run-1".into(),
        message_id: "message-1".into(),
        lock: capture("claude", &executable, "2.1.0", "entry").unwrap(),
        prompt: "hello".into(),
        content: Vec::new(),
        turn_options: ClaudeTurnOptions::from_selection(&AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "claude-haiku".into(),
            effort: AgentChatEffort::Low,
            mode: AgentChatMode::Ask,
        })
        .unwrap(),
        fresh_context: None,
        intent: gent_drivers::LaunchIntent::Start,
        workspace_root: root.to_path_buf(),
        workspace_access: SandboxWorkspaceAccess::ReadOnly,
        mcp_config: None,
    }
}
fn runner(root: &Path, state: &Arc<State>) -> ClaudeStreamRunner<Launcher, Process> {
    let mut runner = ClaudeStreamRunner::new(
        Launcher(Arc::clone(state)),
        BufferPolicy::new(2, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start(root)).unwrap();
    runner
}

#[test]
fn permission_request_retains_suggestions_privately_and_writes_only_its_response() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(br#"{"type":"control_request","request_id":"request-1","request":{"subtype":"can_use_tool","tool_use_id":"tool-1","tool_name":"Bash","input":{"command":"private command"},"permission_suggestions":[{"type":"addDirectories","path":"/private"}]}}
"#.to_vec());
    let effects = runner.poll("run-1").unwrap().unwrap();
    assert_eq!(
        effects,
        vec![ClaudeRunnerEffect::PermissionRequest(
            ClaudePermissionRequest {
                request_id: "request-1".into(),
                tool_use_id: "tool-1".into(),
                tool_name: "Bash".into(),
                operation_preview: Some(serde_json::json!({"command":"private command"})),
                child_id: None,
                started_tool: None,
            }
        )]
    );
    assert!(!format!("{effects:?}").contains("addDirectories"));
    runner
        .respond_permission_with_input(
            "run-1",
            "request-1",
            ClaudePermissionBehavior::Allow,
            true,
            Some(serde_json::json!({"plan":"approved"})),
        )
        .unwrap();
    let writes = state.writes.lock().unwrap();
    assert_eq!(writes.len(), 2);
    let response: serde_json::Value = serde_json::from_slice(&writes[1]).unwrap();
    assert_eq!(response["type"], "control_response");
    assert_eq!(response["response"]["request_id"], "request-1");
    assert_eq!(
        response["response"]["response"]["updatedPermissions"][0]["path"],
        "/private"
    );
    assert_eq!(
        response["response"]["response"]["updatedInput"]["plan"],
        "approved"
    );
}

#[test]
fn duplicate_permission_requests_and_unknown_response_ids_never_write_a_response() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(br#"{"type":"control_request","request_id":"request-1","request":{"subtype":"can_use_tool","tool_use_id":"tool-1","tool_name":"Bash"}}
{"type":"control_request","request_id":"request-1","request":{"subtype":"can_use_tool","tool_use_id":"tool-2","tool_name":"Bash"}}
"#.to_vec());
    let effects = runner.poll("run-1").unwrap().unwrap();
    assert!(matches!(
        effects[0],
        ClaudeRunnerEffect::PermissionRequest(_)
    ));
    assert!(
        matches!(effects[1], ClaudeRunnerEffect::Fact(PublicWireFact::Event(
        NormalizedProviderEvent::TransportDiagnostic { ref classification }
    )) if classification == "duplicateClaudePermissionRequest")
    );
    assert!(
        runner
            .respond_permission("run-1", "unknown", ClaudePermissionBehavior::Deny, false)
            .is_err()
    );
    assert_eq!(state.writes.lock().unwrap().len(), 1);
}

#[test]
fn unrecognized_or_malformed_control_requests_are_answered_with_an_error_so_claude_never_waits() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    let mut effects = Vec::new();
    for frame in [
        br#"{"type":"control_request","request_id":"future-1","request":{"subtype":"future_request","secret":"private"}}"#.as_slice(),
        br#"{"type":"control_request","request_id":"malformed-1","request":{"subtype":"can_use_tool","tool_use_id":"tool-1"}}"#.as_slice(),
        br#"{"type":"control_request","request":{"subtype":"future_request"}}"#.as_slice(),
    ] {
        state.output.lock().unwrap().push_back([frame, b"\n"].concat());
        effects.extend(runner.poll("run-1").unwrap().unwrap());
    }
    let classifications: Vec<&str> = effects
        .iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                NormalizedProviderEvent::TransportDiagnostic { classification },
            )) => Some(classification.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        classifications,
        [
            "unsupportedClaudeControlRequest",
            "malformedClaudeControlRequest",
            "unsupportedClaudeControlRequest"
        ]
    );
    let writes = state.writes.lock().unwrap();
    let responses: Vec<serde_json::Value> = writes[1..]
        .iter()
        .map(|frame| serde_json::from_slice(frame).unwrap())
        .collect();
    assert_eq!(responses.len(), 2);
    for (response, request_id) in responses.iter().zip(["future-1", "malformed-1"]) {
        assert_eq!(response["type"], "control_response");
        assert_eq!(response["response"]["subtype"], "error");
        assert_eq!(response["response"]["request_id"], request_id);
    }
    assert!(!format!("{responses:?}").contains("private"));
}

#[test]
fn permission_cancellation_settles_only_the_named_pending_request() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(
        br#"{"type":"control_request","request_id":"request-1","request":{"subtype":"can_use_tool","tool_use_id":"tool-1","tool_name":"Bash"}}
{"type":"control_request","request_id":"request-2","request":{"subtype":"can_use_tool","tool_use_id":"tool-2","tool_name":"Bash"}}
{"type":"control_cancel_request","request_id":"request-1"}
"#
        .to_vec(),
    );
    let effects = runner.poll("run-1").unwrap().unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, ClaudeRunnerEffect::PermissionRequest(_)))
            .count(),
        2
    );
    assert!(
        runner
            .respond_permission("run-1", "request-1", ClaudePermissionBehavior::Deny, false)
            .is_err()
    );
    runner
        .respond_permission("run-1", "request-2", ClaudePermissionBehavior::Deny, false)
        .unwrap();
}

#[test]
fn runner_correlates_native_tool_results_with_the_preceding_tool_start() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(
        br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool-1","name":"Bash"}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tool-1","content":"private output"}]}}
"#
        .to_vec(),
    );

    let effects = runner.poll("run-1").unwrap().unwrap();
    assert!(matches!(
        &effects[0],
        ClaudeRunnerEffect::Fact(PublicWireFact::Lifecycle(
            NormalizedLifecycleSignal::ToolActivity { activity }
        )) if activity.tool_use_id == "tool-1" && activity.tool_name == "Bash" && activity.phase == ToolPhase::Started
    ));
    assert!(matches!(
        &effects[1],
        ClaudeRunnerEffect::Fact(PublicWireFact::Lifecycle(
            NormalizedLifecycleSignal::ToolActivity { activity }
        )) if activity.tool_use_id == "tool-1" && activity.tool_name == "Bash" && activity.phase == ToolPhase::Completed && activity.output_digest.as_deref().is_some_and(|digest| digest.starts_with("sha256:"))
    ));
    assert!(matches!(
        &effects[2],
        ClaudeRunnerEffect::Fact(PublicWireFact::Event(
            NormalizedProviderEvent::ToolOutputDelta { tool_use_id, text, is_partial: false }
        )) if tool_use_id == "tool-1" && text == "private output"
    ));
}

#[test]
fn runner_keeps_background_child_lifecycle_correlated_to_its_parent_tool() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().push_back(
        br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"parent-tool-1","name":"Task"}]}}
{"type":"system","subtype":"task_started","task_id":"child-1","tool_use_id":"parent-tool-1","description":"d","subagent_type":"general-purpose","is_backgrounded":true,"spawn_depth":1,"task_type":"local_agent"}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"parent-tool-1","content":"Async agent launched successfully.\nagentId: other-1\noutput_file: /tmp/other-1.output"}]}}
{"type":"system","subtype":"task_started","task_id":"bash-1","tool_use_id":"tool-bash","description":"b","is_backgrounded":false,"task_type":"local_bash"}
{"type":"system","subtype":"task_progress","task_id":"child-1","tool_use_id":"parent-tool-1","description":"Running","last_tool_name":"Bash"}
{"type":"system","subtype":"task_updated","task_id":"child-1","patch":{"status":"completed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"child-1","tool_use_id":"parent-tool-1","status":"completed","output_file":"/tmp/child-1.output","summary":"done"}
"#.to_vec(),
    );

    let effects = runner.poll("run-1").unwrap().unwrap();
    let started = effects
        .iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                NormalizedProviderEvent::ChildStarted {
                    child_id,
                    parent_tool_use_id,
                },
            )) => Some((child_id.as_str(), parent_tool_use_id.as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(started, [("child-1", "parent-tool-1")]);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        ClaudeRunnerEffect::Fact(PublicWireFact::Lifecycle(
            gent_types::NormalizedLifecycleSignal::ChildPhase { child_id, .. }
        )) if child_id == "child-1"
    )));
    let terminals = effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                    NormalizedProviderEvent::ChildTerminal { child_id, phase }
                )) if child_id == "child-1" && *phase == gent_types::WorkPhase::Done
            )
        })
        .count();
    assert_eq!(terminals, 1);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        ClaudeRunnerEffect::Fact(PublicWireFact::Event(
            NormalizedProviderEvent::ToolOutputDelta { tool_use_id, .. }
        )) if tool_use_id == "parent-tool-1"
    )));
}

#[test]
fn runner_reads_steer_lifecycle_session_state_and_interrupts_through_the_protocol() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    runner.steer("run-1", "message-1", "also", &[]).unwrap();
    runner.steer("run-1", "message-2", "and", &[]).unwrap();
    let uuid = |frame: &[u8]| {
        serde_json::from_slice::<serde_json::Value>(frame).unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let writes = state.writes.lock().unwrap().clone();
    let (first, second) = (
        uuid(&writes[writes.len() - 2]),
        uuid(&writes[writes.len() - 1]),
    );
    state.output.lock().unwrap().push_back(
        format!(
            "{{\"type\":\"command_lifecycle\",\"command_uuid\":\"{first}\",\"state\":\"queued\"}}\n\
             {{\"type\":\"command_lifecycle\",\"command_uuid\":\"{first}\",\"state\":\"started\"}}\n\
             {{\"type\":\"user\",\"isReplay\":true,\"uuid\":\"{first}\",\"message\":{{\"role\":\"user\",\"content\":\"also\"}}}}\n\
             {{\"type\":\"command_lifecycle\",\"command_uuid\":\"{second}\",\"state\":\"cancelled\"}}\n\
             {{\"type\":\"system\",\"subtype\":\"session_state_changed\",\"state\":\"running\"}}\n\
             {{\"type\":\"system\",\"subtype\":\"session_state_changed\",\"state\":\"idle\"}}\n"
        )
        .into_bytes(),
    );
    let effects = runner.poll("run-1").unwrap().unwrap();
    let observed = effects
        .iter()
        .map(|effect| match effect {
            ClaudeRunnerEffect::MessageStarted { message_id } => format!("consumed:{message_id}"),
            ClaudeRunnerEffect::MessageCancelled { message_id } => format!("returned:{message_id}"),
            ClaudeRunnerEffect::SessionState { idle } => format!("idle:{idle}"),
            other => format!("{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        observed,
        [
            "consumed:message-1",
            "consumed:message-1",
            "returned:message-2",
            "idle:false",
            "idle:true"
        ]
    );
    runner.interrupt("run-1").unwrap();
    let interrupt: serde_json::Value =
        serde_json::from_slice(state.writes.lock().unwrap().last().unwrap()).unwrap();
    assert_eq!(interrupt["type"], "control_request");
    assert_eq!(interrupt["request"]["subtype"], "interrupt");
}

#[test]
fn permission_request_names_the_tool_claude_streamed_and_nothing_for_an_unstreamed_one() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    state.output.lock().unwrap().extend([
        br#"{"type":"assistant","parent_tool_use_id":"agent-1","message":{"content":[{"type":"tool_use","id":"child-bash","name":"Bash","input":{"command":"ls"}}]}}
"#.to_vec(),
        br#"{"type":"control_request","request_id":"request-child","request":{"subtype":"can_use_tool","tool_use_id":"child-bash","tool_name":"Bash","input":{"command":"ls"}}}
"#.to_vec(),
        br#"{"type":"control_request","request_id":"request-workflow","request":{"subtype":"can_use_tool","tool_use_id":"workflow-bash","tool_name":"Bash","input":{"command":"ls"},"agent_id":"workflow-agent"}}
"#.to_vec(),
    ]);
    let mut requests = Vec::new();
    while let Some(effects) = runner.poll("run-1").unwrap() {
        requests.extend(effects.into_iter().filter_map(|effect| match effect {
            ClaudeRunnerEffect::PermissionRequest(request) => Some(request),
            _ => None,
        }));
        if requests.len() == 2 {
            break;
        }
    }
    let started: Vec<_> = requests
        .iter()
        .map(|request| {
            (
                request.tool_use_id.as_str(),
                request
                    .started_tool
                    .as_ref()
                    .and_then(|tool| tool.parent_tool_use_id.as_deref()),
                request.started_tool.is_some(),
            )
        })
        .collect();
    assert_eq!(
        started,
        [
            ("child-bash", Some("agent-1"), true),
            ("workflow-bash", None, false),
        ]
    );
}
