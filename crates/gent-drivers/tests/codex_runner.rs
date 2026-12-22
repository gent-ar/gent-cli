use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gent_drivers::buffering::BufferPolicy;
use gent_drivers::codex_prompt_runner::{CodexPromptRunner, CodexPromptStart};
use gent_drivers::codex_runner::{CodexAppServerRunner, CodexRunStart, CodexRunnerEffect};
use gent_drivers::codex_session::{CodexSessionConfig, CodexTurnOptions};
use gent_drivers::interrupt::{ProcessTreeControl, ProcessTreeError, ProcessTreeSignal};
use gent_drivers::lock::capture;
use gent_drivers::public_protocol::PublicWireFact;
use gent_drivers::supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess, SupervisorError};
use gent_ports::PublicProviderRunner;
use gent_types::{AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection};

fn options() -> CodexTurnOptions {
    CodexTurnOptions::from_selection(
        &AgentChatSelection {
            provider: AgentChatProvider::Codex,
            model: "gpt-5.6".into(),
            effort: AgentChatEffort::Medium,
            mode: AgentChatMode::Agent,
        },
        Some("/work"),
    )
    .unwrap()
}

#[derive(Default)]
struct State {
    output: Mutex<VecDeque<Vec<u8>>>,
    writes: Mutex<Vec<Vec<u8>>>,
    write_fails: Mutex<bool>,
    launches: Mutex<Vec<ProviderLaunch>>,
    exit: Mutex<Option<i32>>,
    signals: Mutex<Vec<ProcessTreeSignal>>,
}

#[derive(Clone)]
struct Process(Arc<State>);

impl ProcessTreeControl for Process {
    fn signal_tree(&self, signal: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
        self.0.signals.lock().unwrap().push(signal);
        Ok(())
    }
}

impl ProviderProcess for Process {
    fn write_frame(&self, frame: &[u8]) -> Result<(), ProcessTreeError> {
        if *self.0.write_fails.lock().unwrap() {
            return Err(ProcessTreeError::Failed("test write failure".into()));
        }
        self.0.writes.lock().unwrap().push(frame.into());
        Ok(())
    }

    fn close_stdin(&self) -> Result<(), ProcessTreeError> {
        Ok(())
    }

    fn next_stdout_chunk(&self) -> Result<Option<Vec<u8>>, ProcessTreeError> {
        Ok(self.0.output.lock().unwrap().pop_front())
    }

    fn try_exit_code(&self) -> Result<Option<Option<i32>>, ProcessTreeError> {
        Ok(self.0.exit.lock().unwrap().map(Some))
    }
}

struct Launcher(Arc<State>);

impl ProcessLauncher for Launcher {
    type Process = Process;

    fn launch(&self, launch: &ProviderLaunch) -> Result<Process, SupervisorError> {
        assert_eq!(launch.provider, "codex");
        assert_eq!(
            launch.arguments,
            [
                "app-server",
                "-c",
                "check_for_update_on_startup=false",
                "-c",
                "features.step_model_switching=true",
                "-c",
                "tools.update_plan.enabled=true"
            ]
        );
        self.0.launches.lock().unwrap().push(launch.clone());
        Ok(Process(Arc::clone(&self.0)))
    }
}

fn start(run_id: &str, root: &Path) -> CodexRunStart {
    let executable = root.join("codex");
    std::fs::write(&executable, "test executable").unwrap();
    CodexRunStart {
        home: gent_drivers::ProviderHome::Default,
        run_id: run_id.into(),
        lock: capture("codex", &executable, "0.144.1", "entry").unwrap(),
        session: CodexSessionConfig {
            working_directory: Some("/work".into()),
            resume_thread_id: None,
            turn_options: options(),
            mcp_servers: None,
        },
        workspace_root: root.to_path_buf(),
        workspace_access: gent_types::SandboxWorkspaceAccess::ReadWrite,
        prompt: "hello".into(),
        attachments: vec![],
        interrupted_reply: None,
    }
}

fn method(frame: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(&frame[..frame.len() - 1]).unwrap()["method"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn owned_process_handshake_is_bounded_and_yields_only_normalized_facts() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(4, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start("run-1", directory.path())).unwrap();
    assert_eq!(
        state.launches.lock().unwrap()[0].workspace_root,
        Some(directory.path().into())
    );
    assert_eq!(method(&state.writes.lock().unwrap()[0]), "initialize");

    state.output.lock().unwrap().push_back(
        br#"{"id":1,"result":{}}
"#
        .to_vec(),
    );
    assert_eq!(runner.poll("run-1").unwrap(), None);
    assert_eq!(
        state.writes.lock().unwrap()[1..]
            .iter()
            .map(|frame| method(frame))
            .collect::<Vec<_>>(),
        ["initialized", "thread/start"]
    );

    state.output.lock().unwrap().push_back(
        br#"{"id":2,"result":{"thread":{"id":"private-thread"}}}
"#
        .to_vec(),
    );
    assert!(matches!(
        runner.poll("run-1").unwrap(),
        Some(effects) if effects.contains(&CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
            provider_session_id: "private-thread".into(),
        }))
    ));
    assert_eq!(
        method(state.writes.lock().unwrap().last().unwrap()),
        "turn/start"
    );

    *state.exit.lock().unwrap() = Some(0);
    assert_eq!(
        runner.poll("run-1").unwrap(),
        Some(vec![CodexRunnerEffect::Exited { code: Some(0) }])
    );
}

#[test]
fn tree_signals_stay_owned_by_the_runner() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(1, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start("run-1", directory.path())).unwrap();
    runner
        .signal("run-1", ProcessTreeSignal::Interrupt)
        .unwrap();
    assert_eq!(
        state.signals.lock().unwrap().as_slice(),
        &[ProcessTreeSignal::Interrupt]
    );
}

#[test]
fn failed_initial_write_terminates_the_new_process_tree() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    *state.write_fails.lock().unwrap() = true;
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(1, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    assert!(runner.start(start("run-1", directory.path())).is_err());
    assert_eq!(
        state.signals.lock().unwrap().as_slice(),
        &[ProcessTreeSignal::Terminate]
    );
}

#[test]
fn prompt_adapter_preserves_the_first_pending_prompt_until_durable_start() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let runner = CodexPromptRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(1, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
        None,
        None,
    );
    runner
        .prepare(
            "run-1".into(),
            CodexPromptStart {
                home: gent_drivers::ProviderHome::Default,
                working_directory: Some("/work".into()),
                workspace_root: directory.path().into(),
                workspace_access: gent_types::SandboxWorkspaceAccess::ReadWrite,
                prompt: "first".into(),
                fresh_context: None,
                turn_options: options(),
                attachments: vec![],
                mcp_servers: None,
                interrupted_reply: None,
            },
        )
        .unwrap();
    assert!(
        runner
            .prepare(
                "run-1".into(),
                CodexPromptStart {
                    home: gent_drivers::ProviderHome::Default,
                    working_directory: Some("/other".into()),
                    workspace_root: directory.path().into(),
                    workspace_access: gent_types::SandboxWorkspaceAccess::ReadWrite,
                    prompt: "must-not-replace".into(),
                    fresh_context: None,
                    turn_options: options(),
                    attachments: vec![],
                    mcp_servers: None,
                    interrupted_reply: None,
                },
            )
            .is_err()
    );
    let request = start("run-1", directory.path());
    PublicProviderRunner::start(&runner, "run-1", &request.lock).unwrap();
    assert_eq!(method(&state.writes.lock().unwrap()[0]), "initialize");
}

#[test]
fn owned_process_reuses_ready_thread_for_later_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(4, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start("run-1", directory.path())).unwrap();
    for frame in [
        br#"{"id":1,"result":{}}
"# as &[u8],
        br#"{"method":"thread/started","params":{"thread":{"id":"private-thread"}}}
"#,
        br#"{"id":2,"result":{"thread":{"id":"private-thread"}}}
"#,
        br#"{"method":"turn/started","params":{"threadId":"private-thread","turn":{"id":"turn-1"}}}
"#,
        br#"{"id":3,"result":{"turn":{"id":"turn-1"}}}
"#,
        br#"{"method":"turn/completed","params":{"threadId":"private-thread","turn":{"id":"turn-1"}}}
"#,
    ] {
        state.output.lock().unwrap().push_back(frame.into());
        runner.poll("run-1").unwrap();
    }
    runner.submit_turn("run-1", "follow-up", &[], None).unwrap();
    let frame = state.writes.lock().unwrap().last().unwrap().clone();
    let value: serde_json::Value = serde_json::from_slice(&frame[..frame.len() - 1]).unwrap();
    assert_eq!(value["method"], "turn/start");
    assert_eq!(value["params"]["threadId"], "private-thread");
    assert_eq!(value["params"]["input"][0]["text"], "follow-up");
}

#[test]
fn an_over_ceiling_frame_is_skipped_with_a_typed_diagnostic_and_the_turn_continues() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(4, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start("run-1", directory.path())).unwrap();
    {
        let mut output = state.output.lock().unwrap();
        for _ in 0..=gent_drivers::MAX_PROVIDER_FRAME_BYTES / 4096 {
            output.push_back(vec![b'x'; 4096]);
        }
        output.push_back(b"\n{\"id\":1,\"result\":{}}\n".to_vec());
    }
    let mut effects = Vec::new();
    while !state.output.lock().unwrap().is_empty() {
        effects.extend(runner.poll("run-1").unwrap().unwrap_or_default());
    }
    assert!(
        effects.contains(&CodexRunnerEffect::Fact(PublicWireFact::Event(
            gent_types::NormalizedProviderEvent::TransportDiagnostic {
                classification: gent_types::OVERSIZED_PROVIDER_FRAME_DIAGNOSTIC.into(),
            }
        )))
    );
    assert_eq!(
        state.writes.lock().unwrap()[1..]
            .iter()
            .map(|frame| method(frame))
            .collect::<Vec<_>>(),
        ["initialized", "thread/start"]
    );
}

#[test]
fn steer_ack_behind_large_output_is_drained_with_a_bounded_poll_budget() {
    let directory = tempfile::tempdir().unwrap();
    let state = Arc::new(State::default());
    let mut runner = CodexAppServerRunner::new(
        Launcher(Arc::clone(&state)),
        BufferPolicy::new(4, gent_drivers::MAX_PROVIDER_FRAME_BYTES, 0, 0).unwrap(),
    );
    runner.start(start("run-1", directory.path())).unwrap();
    for frame in [
        serde_json::json!({"id":1,"result":{}}),
        serde_json::json!({"id":2,"result":{"thread":{"id":"thread-private"}}}),
        serde_json::json!({"method":"turn/started","params":{"threadId":"thread-private","turn":{"id":"turn-1"}}}),
        serde_json::json!({"id":3,"result":{"turn":{"id":"turn-1"}}}),
    ] {
        state
            .output
            .lock()
            .unwrap()
            .push_back(format!("{frame}\n").into_bytes());
        runner.poll("run-1").unwrap();
    }
    runner
        .steer_turn("run-1", "steer-1", "change direction", &[])
        .unwrap();
    let ack = serde_json::json!({"method":"item/started","params":{"threadId":"thread-private","turnId":"turn-1","item":{"type":"userMessage","id":"item","clientId":"steer-1","content":[]}}});
    assert!(
        runner.poll("run-1").unwrap().is_none(),
        "a write is not acceptance"
    );
    // A real-size provider frame fragmented exactly like the OS reader's 4 KiB chunks.
    let frame = serde_json::json!({"type":"diagnostic","method":"diagnostic","payload":"x".repeat(1024 * 1024)});
    let bytes = format!("{frame}\n{ack}\n").into_bytes();
    let chunks = bytes
        .chunks(4096)
        .map(<[u8]>::to_vec)
        .collect::<VecDeque<_>>();
    let chunk_count = chunks.len();
    *state.output.lock().unwrap() = chunks;
    let started = std::time::Instant::now();
    let mut accepted = false;
    let mut polls = 0;
    while polls < 300 {
        polls += 1;
        let effects = runner.poll("run-1").unwrap().unwrap_or_default();
        if polls == 1 {
            let remaining = state.output.lock().unwrap().len();
            assert!(
                remaining < chunk_count && remaining >= chunk_count - 16,
                "one busy session must yield after its bounded backlog"
            );
        }
        if effects.contains(&CodexRunnerEffect::Steer(
            gent_drivers::codex_session::CodexSteerOutcome::Consumed {
                message_id: "steer-1".into(),
            },
        )) {
            accepted = true;
            break;
        }
    }
    assert!(
        accepted,
        "a ready steer acknowledgment must eventually arrive"
    );
    eprintln!(
        "codex 1MiB backlog: {chunk_count} chunks, {polls} polls, {:?} CPU/wall elapsed (excludes scheduler waits)",
        started.elapsed()
    );
    assert!(
        polls <= 17,
        "a ready acknowledgment took {polls} scheduler ticks behind 1 MiB output"
    );
    assert!(
        runner.poll("run-1").unwrap().is_none(),
        "acceptance is emitted once"
    );
}
