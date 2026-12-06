use gent_drivers::codex_session::{CodexSessionConfig, CodexSettingsOutcome, CodexTurnOptions};
use gent_drivers::codex_turn::{CodexTurnDriver, CodexTurnEffect};
use gent_types::{AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection};
use serde_json::{Value, json};

fn options(model: &str, effort: AgentChatEffort) -> CodexTurnOptions {
    CodexTurnOptions::from_selection(
        &AgentChatSelection {
            provider: AgentChatProvider::Codex,
            model: model.into(),
            effort,
            mode: AgentChatMode::Agent,
        },
        Some("/work"),
    )
    .unwrap()
}

fn receive(driver: &mut CodexTurnDriver, frame: Value) -> Vec<CodexTurnEffect> {
    driver.receive(frame.to_string().as_bytes()).unwrap()
}

fn live_turn() -> CodexTurnDriver {
    let config = CodexSessionConfig {
        working_directory: Some("/work".into()),
        resume_thread_id: None,
        turn_options: options("gpt-5.6", AgentChatEffort::Medium),
        mcp_servers: None,
    };
    let (mut driver, _) = CodexTurnDriver::start(config, "first", None).unwrap();
    for frame in [
        json!({"id": 1, "result": {}}),
        json!({"id": 2, "result": {"thread": {"id": "thread-private"}}}),
        json!({"method": "turn/started", "params": {"threadId": "thread-private", "turn": {"id": "turn-1"}}}),
        json!({"id": 3, "result": {"turn": {"id": "turn-1"}}}),
    ] {
        receive(&mut driver, frame);
    }
    driver
}

fn written(effect: Option<CodexTurnEffect>) -> Value {
    let Some(CodexTurnEffect::Write(frame)) = effect else {
        panic!("a live settings change must be a provider write");
    };
    serde_json::from_slice(&frame).unwrap()
}

fn settled(effects: Vec<CodexTurnEffect>) -> Vec<CodexSettingsOutcome> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            CodexTurnEffect::Settings(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn a_model_and_effort_change_targets_the_running_turn_and_reports_codex_applying_it() {
    let mut driver = live_turn();
    let frame = written(
        driver
            .update_settings(&options("gpt-5.6-luna", AgentChatEffort::High))
            .unwrap(),
    );
    assert_eq!(
        frame,
        json!({"jsonrpc": "2.0", "id": 4, "method": "turn/settings/update", "params": {
            "threadId": "thread-private", "turnId": "turn-1", "model": "gpt-5.6-luna", "effort": "high"
        }})
    );
    assert_eq!(
        settled(receive(
            &mut driver,
            json!({"id": 4, "result": {"status": "applied"}})
        )),
        [CodexSettingsOutcome::Applied]
    );
}

#[test]
fn a_change_codex_cannot_apply_to_the_running_turn_is_reported_for_the_next_turn_with_its_reason() {
    let mut driver = live_turn();
    driver
        .update_settings(&options("gpt-5.6-luna", AgentChatEffort::Low))
        .unwrap();
    assert_eq!(
        settled(receive(
            &mut driver,
            json!({"id": 4, "result": {"status": "targetUnavailable"}})
        )),
        [CodexSettingsOutcome::NextTurn {
            message: Some(
                "Codex did not apply the change to the running turn (targetUnavailable)".into()
            )
        }]
    );
    driver
        .update_settings(&options("gpt-5.6", AgentChatEffort::Low))
        .unwrap();
    assert_eq!(
        settled(receive(
            &mut driver,
            json!({"id": 5, "error": {"code": -32600, "message": "Invalid request: unknown variant `turn/settings/update`"}})
        )),
        [CodexSettingsOutcome::NextTurn {
            message: Some("Invalid request: unknown variant `turn/settings/update`".into())
        }]
    );
}

#[test]
fn a_change_while_idle_needs_no_request_and_the_next_turn_starts_with_it() {
    let mut driver = live_turn();
    receive(
        &mut driver,
        json!({"method": "turn/completed", "params": {"threadId": "thread-private", "turn": {"id": "turn-1", "status": "completed"}}}),
    );
    assert!(
        driver
            .update_settings(&options("gpt-5.6-luna", AgentChatEffort::High))
            .unwrap()
            .is_none()
    );
    let effects = driver.submit("next", None, &[], None).unwrap();
    let frame = written(effects.into_iter().next());
    assert_eq!(frame["method"], json!("turn/start"));
    assert_eq!(frame["params"]["model"], json!("gpt-5.6-luna"));
    assert_eq!(frame["params"]["effort"], json!("high"));
}
