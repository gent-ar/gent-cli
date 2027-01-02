use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gent_drivers::buffering::BufferPolicy;
use gent_drivers::claude_runner::{ClaudeRunStart, ClaudeRunnerEffect, ClaudeStreamRunner};
use gent_drivers::claude_turn_options::ClaudeTurnOptions;
use gent_drivers::interrupt::{ProcessTreeControl, ProcessTreeError, ProcessTreeSignal};
use gent_drivers::lock::capture;
use gent_drivers::public_protocol::PublicWireFact;
use gent_drivers::supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess, SupervisorError};
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection,
    NormalizedLifecycleSignal, NormalizedProviderEvent, SandboxWorkspaceAccess, ToolPhase,
    WorkPhase,
};

const LAUNCH: &[u8] = br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"PowerShell","input":{"command":"py -3 -c \"import time; time.sleep(60)\"","run_in_background":true}}]}}
{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"Sleep"}]}
{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_1","description":"Sleep","is_backgrounded":true,"task_type":"local_bash"}
{"type":"user","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Command running in background with ID: b1.","is_error":false}]},"parent_tool_use_id":null}
"#;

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
            turn_options: ClaudeTurnOptions::from_selection(&AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "claude-haiku".into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Agent,
            })
            .unwrap(),
            fresh_context: None,
            intent: gent_drivers::LaunchIntent::Start,
            workspace_root: root.to_path_buf(),
            workspace_access: SandboxWorkspaceAccess::ReadOnly,
            mcp_config: None,
        })
        .unwrap();
    runner
}

fn phases(
    runner: &mut ClaudeStreamRunner<Launcher, Process>,
    frames: &[u8],
    state: &State,
) -> Vec<ToolPhase> {
    state.output.lock().unwrap().push_back(frames.to_vec());
    runner
        .poll("run-1")
        .unwrap()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::Fact(PublicWireFact::Lifecycle(
                NormalizedLifecycleSignal::ToolActivity { activity },
            )) if activity.tool_use_id == "toolu_1" => Some(activity.phase),
            _ => None,
        })
        .collect()
}

fn written(state: &State) -> Vec<serde_json::Value> {
    state
        .writes
        .lock()
        .unwrap()
        .iter()
        .flat_map(|input| {
            serde_json::Deserializer::from_slice(input)
                .into_iter::<serde_json::Value>()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
        })
        .filter(|frame: &serde_json::Value| frame["type"] == "control_request")
        .map(|frame| frame["request"].clone())
        .collect()
}

#[test]
fn a_background_shell_stays_live_past_its_launch_until_claude_reports_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    assert_eq!(
        phases(&mut runner, LAUNCH, &state),
        [
            ToolPhase::Started,
            ToolPhase::Background,
            ToolPhase::Background
        ]
    );
    assert_eq!(
        phases(
            &mut runner,
            br#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}
{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"completed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_1","status":"completed","output_file":"","summary":"done"}
"#,
            &state,
        ),
        [ToolPhase::Completed]
    );
}

fn session_states(
    runner: &mut ClaudeStreamRunner<Launcher, Process>,
    frames: &[u8],
    state: &State,
) -> Vec<bool> {
    state.output.lock().unwrap().push_back(frames.to_vec());
    runner
        .poll("run-1")
        .unwrap()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::SessionState { idle } => Some(idle),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_idle_with_a_background_shell_open_keeps_the_session_running_until_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, LAUNCH, &state);
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"result","subtype":"success","is_error":false,"result":"LAUNCHED"}
{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [false]
    );
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}
{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"completed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_1","status":"completed","output_file":"","summary":"done"}
{"type":"system","subtype":"session_state_changed","state":"running"}
{"type":"result","subtype":"success","is_error":false,"result":"DONE-SEEN"}
{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [false, true]
    );
}

#[test]
fn stop_ends_every_background_shell_through_claude_stop_task() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, LAUNCH, &state);
    runner.interrupt("run-1").unwrap();
    assert_eq!(
        written(&state),
        [
            serde_json::json!({"subtype":"interrupt","cancel_queued":true}),
            serde_json::json!({"subtype":"stop_task","task_id":"b1"}),
        ]
    );
    assert_eq!(
        phases(
            &mut runner,
            br#"{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"killed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_1","status":"stopped","output_file":"","summary":"Sleep"}
{"type":"control_response","response":{"subtype":"success","request_id":"gent-stop-task-b1","response":{}}}
"#,
            &state,
        ),
        [ToolPhase::Interrupted]
    );
    runner.interrupt("run-1").unwrap();
    assert_eq!(written(&state).len(), 3);
}

const FOREGROUND: &[u8] = br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"sleep 20 && echo SLEPT"}}]}}
{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_1","description":"Sleep","is_backgrounded":false,"task_type":"local_bash"}
"#;
const MOVED: &[u8] = br#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"Sleep"}]}
{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"is_backgrounded":true}}
{"type":"control_response","response":{"subtype":"success","request_id":"gent-background-toolu_1","response":{"backgrounded":true}}}
{"type":"user","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"Command was manually backgrounded by user with ID: b1.","is_error":false}]},"parent_tool_use_id":null}
"#;

fn background_request(tool_use_id: &str) -> serde_json::Value {
    serde_json::json!({"subtype":"background_tasks","tool_use_id":tool_use_id})
}

#[test]
fn a_command_that_moves_to_the_background_while_it_runs_is_tracked_like_one_launched_there() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    assert_eq!(
        phases(&mut runner, FOREGROUND, &state),
        [ToolPhase::Started, ToolPhase::Started]
    );
    assert_eq!(
        phases(&mut runner, MOVED, &state),
        [ToolPhase::Background, ToolPhase::Background]
    );
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"result","subtype":"success","is_error":false,"result":"MOVED"}
{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [false]
    );
    runner.interrupt("run-1").unwrap();
    assert_eq!(
        written(&state).last(),
        Some(&serde_json::json!({"subtype":"stop_task","task_id":"b1"}))
    );
    assert_eq!(
        phases(
            &mut runner,
            br#"{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"completed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_1","status":"completed","output_file":"","summary":"done"}
"#,
            &state,
        ),
        [ToolPhase::Completed]
    );
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [true]
    );
}

#[test]
fn a_foreground_command_that_ends_in_its_turn_is_never_background_work() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, FOREGROUND, &state);
    assert_eq!(
        phases(
            &mut runner,
            br#"{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"toolu_1","status":"completed","output_file":"","summary":"done"}
{"type":"user","message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"SLEPT","is_error":false}]},"parent_tool_use_id":null}
"#,
            &state,
        ),
        [ToolPhase::Completed]
    );
    runner.steer("run-1", "steer-1", "also", &[]).unwrap();
    assert!(written(&state).is_empty());
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [true]
    );
}

#[test]
fn a_move_reported_together_with_the_end_leaves_no_background_work_open() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, FOREGROUND, &state);
    assert_eq!(
        session_states(
            &mut runner,
            br#"{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"is_backgrounded":true,"status":"completed","end_time":1}}
{"type":"system","subtype":"session_state_changed","state":"idle"}
"#,
            &state,
        ),
        [true]
    );
}

#[test]
fn a_joined_message_moves_the_command_the_turn_waits_on_to_the_background() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, FOREGROUND, &state);
    assert!(written(&state).is_empty());
    runner.steer("run-1", "steer-1", "also", &[]).unwrap();
    assert_eq!(written(&state), [background_request("toolu_1")]);
    phases(&mut runner, MOVED, &state);
    runner.steer("run-1", "steer-2", "and", &[]).unwrap();
    assert_eq!(written(&state).len(), 1);
}

#[test]
fn a_command_that_starts_while_a_joined_message_waits_moves_to_the_background() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    runner.steer("run-1", "steer-1", "also", &[]).unwrap();
    assert!(written(&state).is_empty());
    phases(&mut runner, FOREGROUND, &state);
    assert_eq!(written(&state), [background_request("toolu_1")]);
}

#[test]
fn a_joined_message_moves_a_sub_agent_and_leaves_the_commands_inside_it_alone() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(
        &mut runner,
        br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_agent","name":"Agent","input":{"description":"Sleep"}}]}}
{"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"toolu_agent","description":"Sleep","subagent_type":"general-purpose","is_backgrounded":false,"spawn_depth":1,"task_type":"local_agent"}
{"type":"assistant","parent_tool_use_id":"toolu_agent","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"sleep 20"}}]}}
{"type":"system","subtype":"task_started","task_id":"b1","owned_by_subagent":true,"parent_task_id":"a1","tool_use_id":"toolu_1","description":"Sleep","is_backgrounded":false,"task_type":"local_bash"}
"#,
        &state,
    );
    runner.steer("run-1", "steer-1", "also", &[]).unwrap();
    assert_eq!(written(&state), [background_request("toolu_agent")]);
    state.output.lock().unwrap().push_back(
        br#"{"type":"system","subtype":"task_updated","task_id":"a1","patch":{"is_backgrounded":true}}
{"type":"system","subtype":"task_updated","task_id":"a1","patch":{"status":"completed","end_time":1}}
{"type":"system","subtype":"task_notification","task_id":"a1","tool_use_id":"toolu_agent","status":"completed","output_file":"","summary":"done"}
"#
        .to_vec(),
    );
    assert_eq!(
        runner.poll("run-1").unwrap().unwrap(),
        [
            ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                NormalizedProviderEvent::ChildStarted {
                    child_id: "a1".into(),
                    parent_tool_use_id: "toolu_agent".into(),
                }
            )),
            ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                NormalizedProviderEvent::ChildTerminal {
                    child_id: "a1".into(),
                    phase: WorkPhase::Done,
                }
            )),
        ]
    );
}

const AGENT: &[u8] = br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_agent","name":"Agent","input":{"description":"Sleep"}}]}}
{"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"toolu_agent","description":"Sleep","subagent_type":"general-purpose","is_backgrounded":false,"spawn_depth":1,"task_type":"local_agent"}
"#;
const AGENT_MOVED: &[u8] =
    br#"{"type":"system","subtype":"task_updated","task_id":"a1","patch":{"is_backgrounded":true}}
"#;
const AGENT_KILLED: &[u8] =
    br#"{"type":"system","subtype":"task_updated","task_id":"a1","patch":{"status":"killed","end_time":1}}
{"type":"control_response","response":{"subtype":"error","request_id":"gent-stop-task-a1","error":"No task found with ID: a1"}}
"#;

fn stop_after(frames: &[&[u8]]) {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    phases(&mut runner, AGENT, &state);
    runner.steer("run-1", "steer-1", "also", &[]).unwrap();
    for frame in frames {
        phases(&mut runner, frame, &state);
    }
    runner.interrupt("run-1").unwrap();
    assert_eq!(
        written(&state),
        [
            background_request("toolu_agent"),
            serde_json::json!({"subtype":"interrupt","cancel_queued":true}),
            serde_json::json!({"subtype":"stop_task","task_id":"a1"}),
        ]
    );
    phases(&mut runner, AGENT_KILLED, &state);
    runner.interrupt("run-1").unwrap();
    assert_eq!(written(&state).len(), 4);
}

#[test]
fn stop_ends_a_sub_agent_that_a_joined_message_moved_to_the_background() {
    stop_after(&[AGENT_MOVED]);
}

#[test]
fn stop_ends_a_sub_agent_whose_move_to_the_background_is_not_reported_yet() {
    stop_after(&[]);
}

fn replay(recording: &str) -> (usize, Vec<&'static str>) {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = runner(directory.path(), &state);
    let mut claude_idles = 0;
    let mut events = Vec::new();
    for line in recording.lines() {
        let recorded: serde_json::Value = serde_json::from_str(line).unwrap();
        let frame = &recorded["frame"];
        claude_idles += usize::from(frame["state"] == "idle");
        state
            .output
            .lock()
            .unwrap()
            .push_back(format!("{frame}\n").into_bytes());
        for effect in runner.poll("run-1").unwrap().unwrap_or_default() {
            let event = match effect {
                ClaudeRunnerEffect::SessionState { idle: true } => "idle",
                ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                    NormalizedProviderEvent::ChildStarted { .. },
                )) => "started",
                ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                    NormalizedProviderEvent::ChildTerminal { .. },
                )) => "ended",
                ClaudeRunnerEffect::Fact(PublicWireFact::Lifecycle(
                    NormalizedLifecycleSignal::ToolActivity { activity },
                )) if activity.tool_use_id == "toolu_1" && activity.tool_name == "Bash" => {
                    match activity.phase {
                        ToolPhase::Background => "started",
                        ToolPhase::Completed => "ended",
                        _ => continue,
                    }
                }
                _ => continue,
            };
            if events.last() != Some(&event) {
                events.push(event);
            }
        }
    }
    (claude_idles, events)
}

#[test]
fn recorded_claude_is_idle_only_after_its_background_sub_agent_ends() {
    assert_eq!(
        replay(include_str!("claude_background_work/sub-agent.jsonl")),
        (1, vec!["started", "ended", "idle"])
    );
}

#[test]
fn recorded_claude_is_idle_while_its_background_command_runs_and_the_driver_waits_for_the_end() {
    assert_eq!(
        replay(include_str!("claude_background_work/command.jsonl")),
        (2, vec!["started", "ended", "idle"])
    );
}
