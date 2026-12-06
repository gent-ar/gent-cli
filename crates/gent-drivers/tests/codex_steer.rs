use gent_drivers::codex_session::{CodexSessionConfig, CodexSteerOutcome, CodexTurnOptions};
use gent_drivers::codex_turn::{CodexTurnDriver, CodexTurnEffect};
use gent_types::{AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection};
use serde_json::{Value, json};

fn live_turn() -> CodexTurnDriver {
    let config = CodexSessionConfig {
        working_directory: Some("/work".into()),
        resume_thread_id: None,
        turn_options: CodexTurnOptions::from_selection(
            &AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            },
            Some("/work"),
        )
        .unwrap(),
        mcp_servers: None,
    };
    let (mut driver, _) = CodexTurnDriver::start(config, "first", None).unwrap();
    for frame in [
        json!({"id": 1, "result": {}}),
        json!({"id": 2, "result": {"thread": {"id": "thread-private"}}}),
        json!({"method": "turn/started", "params": {"threadId": "thread-private", "turn": {"id": "turn-1"}}}),
        json!({"id": 3, "result": {"turn": {"id": "turn-1"}}}),
    ] {
        driver.receive(frame.to_string().as_bytes()).unwrap();
    }
    driver
}

fn written(effect: CodexTurnEffect) -> Value {
    let CodexTurnEffect::Write(frame) = effect else {
        panic!("a steer must be a provider write");
    };
    serde_json::from_slice(&frame).unwrap()
}

fn steers(driver: &mut CodexTurnDriver, frame: Value) -> Vec<CodexSteerOutcome> {
    driver
        .receive(frame.to_string().as_bytes())
        .unwrap()
        .into_iter()
        .filter_map(|effect| match effect {
            CodexTurnEffect::Steer(outcome) => Some(outcome),
            _ => None,
        })
        .collect()
}

fn consumed(client_id: &str) -> Value {
    json!({"method": "item/started", "params": {"threadId": "thread-private", "turnId": "turn-1", "startedAtMs": 1, "item": {"type": "userMessage", "id": "item", "clientId": client_id, "content": []}}})
}

#[test]
fn a_steer_targets_the_live_turn_and_reports_consumption_by_its_gent_message() {
    let mut driver = live_turn();
    let frame = written(driver.steer("message-1", "also this", &[]).unwrap());
    assert_eq!(
        frame,
        json!({"jsonrpc": "2.0", "id": 4, "method": "turn/steer", "params": {
            "threadId": "thread-private", "expectedTurnId": "turn-1",
            "input": [{"type": "text", "text": "also this"}], "clientUserMessageId": "message-1"
        }})
    );
    assert!(
        steers(
            &mut driver,
            json!({"id": 4, "result": {"turnId": "turn-1"}})
        )
        .is_empty()
    );
    assert!(steers(&mut driver, consumed("someone-else")).is_empty());
    assert_eq!(
        steers(&mut driver, consumed("message-1")),
        [CodexSteerOutcome::Consumed {
            message_id: "message-1".into()
        }]
    );
    assert!(steers(&mut driver, consumed("message-1")).is_empty());
}

#[test]
fn completed_user_item_confirms_delivery_even_if_the_request_ack_is_late() {
    let mut driver = live_turn();
    driver.steer("message-1", "also this", &[]).unwrap();
    let mut completed = consumed("message-1");
    completed["method"] = "item/completed".into();
    assert_eq!(
        steers(&mut driver, completed),
        [CodexSteerOutcome::Consumed {
            message_id: "message-1".into()
        }]
    );
    assert!(steers(&mut driver, json!({"method":"turn/completed","params":{"threadId":"thread-private","turn":{"id":"turn-1"}}})).is_empty());
    assert!(
        steers(
            &mut driver,
            json!({"id": 4, "result": {"turnId": "turn-1"}})
        )
        .is_empty()
    );
}

#[test]
fn a_turn_is_steerable_exactly_while_turn_steer_would_be_written() {
    let config = CodexSessionConfig {
        working_directory: Some("/work".into()),
        resume_thread_id: None,
        turn_options: CodexTurnOptions::from_selection(
            &AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            },
            Some("/work"),
        )
        .unwrap(),
        mcp_servers: None,
    };
    let (mut driver, _) = CodexTurnDriver::start(config, "first", None).unwrap();
    for frame in [
        json!({"id": 1, "result": {}}),
        json!({"id": 2, "result": {"thread": {"id": "thread-private"}}}),
    ] {
        assert!(!driver.steerable());
        driver.receive(frame.to_string().as_bytes()).unwrap();
    }
    assert!(!driver.steerable());
    assert!(driver.clone().steer("early", "too early", &[]).is_err());
    driver
        .receive(json!({"method": "turn/started", "params": {"threadId": "thread-private", "turn": {"id": "turn-1"}}}).to_string().as_bytes())
        .unwrap();
    assert!(!driver.steerable());
    assert!(
        driver
            .clone()
            .steer("announced", "still early", &[])
            .is_err()
    );
    driver
        .receive(
            json!({"id": 3, "result": {"turn": {"id": "turn-1"}}})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(driver.steerable());
    assert!(driver.clone().steer("live", "now", &[]).is_ok());
    driver
        .receive(br#"{"method":"turn/completed","params":{"threadId":"thread-private","turn":{"id":"turn-1"}}}"#)
        .unwrap();
    assert!(!driver.steerable());
}

#[test]
fn a_rejected_steer_is_reported_without_failing_the_session() {
    let mut driver = live_turn();
    driver.steer("message-1", "too late", &[]).unwrap();
    assert_eq!(
        steers(
            &mut driver,
            json!({"id": 4, "error": {"code": -32600, "message": "no active turn to steer"}})
        ),
        [CodexSteerOutcome::Rejected {
            message_id: "message-1".into(),
            error: "no active turn to steer".into(),
        }]
    );
    driver
        .receive(br#"{"method":"turn/completed","params":{"threadId":"thread-private","turn":{"id":"turn-1"}}}"#)
        .unwrap();
    assert!(driver.submit("next", None, &[], None).is_ok());
}

#[test]
fn a_consumption_echo_requires_the_exact_native_thread_and_turn_written() {
    let mut driver = live_turn();
    driver.steer("message-1", "also this", &[]).unwrap();
    for field in ["threadId", "turnId"] {
        let mut wrong = consumed("message-1");
        wrong["params"][field] = "other-scope".into();
        assert!(steers(&mut driver, wrong).is_empty());
        let mut missing = consumed("message-1");
        missing["params"].as_object_mut().unwrap().remove(field);
        assert!(steers(&mut driver, missing).is_empty());
    }
    assert_eq!(
        steers(&mut driver, consumed("message-1")),
        [CodexSteerOutcome::Consumed {
            message_id: "message-1".into()
        }]
    );
}

#[test]
fn a_turn_end_without_consumption_or_a_late_acceptance_is_unconfirmed() {
    let mut driver = live_turn();
    driver.steer("accepted", "held", &[]).unwrap();
    driver.steer("unanswered", "held", &[]).unwrap();
    steers(
        &mut driver,
        json!({"id": 4, "result": {"turnId": "turn-1"}}),
    );
    let ended = json!({"method": "turn/completed", "params": {"threadId": "thread-private", "turn": {"id": "turn-1", "status": "interrupted"}}});
    assert_eq!(
        steers(&mut driver, ended),
        [CodexSteerOutcome::Unconfirmed {
            message_id: "accepted".into()
        }]
    );
    assert_eq!(
        steers(
            &mut driver,
            json!({"id": 5, "result": {"turnId": "turn-1"}})
        ),
        [CodexSteerOutcome::Unconfirmed {
            message_id: "unanswered".into()
        }]
    );
    assert!(driver.steer("idle", "no turn", &[]).is_err());
}

#[test]
fn unconsumed_steers_return_in_the_order_they_were_written() {
    let mut driver = live_turn();
    for message_id in ["message-z", "message-m", "message-a"] {
        driver.steer(message_id, "held", &[]).unwrap();
    }
    for id in 4..7 {
        steers(
            &mut driver,
            json!({"id": id, "result": {"turnId": "turn-1"}}),
        );
    }
    let ended = json!({"method": "turn/completed", "params": {"threadId": "thread-private", "turn": {"id": "turn-1", "status": "interrupted"}}});
    assert_eq!(
        steers(&mut driver, ended),
        ["message-z", "message-m", "message-a"].map(|message_id| {
            CodexSteerOutcome::Unconfirmed {
                message_id: message_id.into(),
            }
        })
    );
}
