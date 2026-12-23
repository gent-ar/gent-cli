use serde_json::{Value, json};

use super::WrittenMessages;
use crate::claude_runner::ClaudeRunnerEffect;

fn message_uuid(message_id: &str) -> String {
    format!("uuid-{message_id}")
}

impl WrittenMessages {
    fn write(&mut self, message_id: &str) {
        self.written(message_uuid(message_id), message_id);
    }

    fn join(&mut self, message_id: &str) {
        self.joined(message_uuid(message_id), message_id);
    }
}

fn lifecycle(
    messages: &mut WrittenMessages,
    message_id: &str,
    state: &str,
) -> Vec<ClaudeRunnerEffect> {
    messages.lifecycle(Some(&Value::String(message_uuid(message_id))), state)
}

fn init() -> Value {
    json!({"type":"system","subtype":"init","model":"claude-haiku-4-5-20251001"})
}

fn result(message_ids: &[&str], continuation: bool) -> Value {
    let uuids = message_ids
        .iter()
        .map(|id| message_uuid(id))
        .collect::<Vec<_>>();
    let mut frame = json!({"type":"result","subtype":"success","user_message_uuids":uuids});
    if continuation {
        frame["origin"] = json!({"kind":"task-notification"});
    }
    frame
}

fn turn_result(message_ids: &[&str], continuation: bool) -> [ClaudeRunnerEffect; 1] {
    [ClaudeRunnerEffect::TurnResult {
        message_ids: message_ids.iter().map(|id| (*id).to_owned()).collect(),
        continuation,
    }]
}

fn withdrawal_answer(message_id: &str, cancelled: bool) -> Value {
    json!({"type":"control_response","response":{"subtype":"success",
           "request_id":format!("gent-withdraw-{}", message_uuid(message_id)),
           "response":{"cancelled":cancelled}}})
}

#[test]
fn a_result_that_lists_a_message_claude_never_started_reports_it_started_first() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt");
    lifecycle(&mut messages, "prompt", "started");
    messages.join("first");
    messages.join("second");
    let started = |message_id: &str| ClaudeRunnerEffect::MessageStarted {
        message_id: message_id.into(),
    };
    let effects = messages.result(&result(&["prompt", "second", "first"], false));
    assert_eq!(effects[..2], [started("first"), started("second")]);
    let ClaudeRunnerEffect::TurnResult { message_ids, .. } = &effects[2] else {
        panic!("the turn result follows the messages it lists");
    };
    assert_eq!(message_ids.len(), 3);
    assert_eq!(messages.session(true), Vec::<String>::new());
}

#[test]
fn an_idle_session_returns_a_joined_message_claude_does_not_hold() {
    let mut messages = WrittenMessages::default();
    messages.write("next-turn");
    messages.join("lost");
    messages.join("held");
    assert_eq!(messages.session(false), Vec::<String>::new());
    assert_eq!(
        messages.withdrawal(&withdrawal_answer("lost", false)),
        Some(vec![])
    );
    assert_eq!(
        messages.session(true),
        [message_uuid("lost"), message_uuid("held")]
    );
    assert_eq!(
        messages.withdrawal(&withdrawal_answer("lost", false)),
        Some(vec![ClaudeRunnerEffect::MessageCancelled {
            message_id: "lost".into()
        }])
    );
    assert_eq!(
        messages.withdrawal(&withdrawal_answer("held", true)),
        Some(vec![])
    );
    assert_eq!(
        lifecycle(&mut messages, "held", "cancelled"),
        [ClaudeRunnerEffect::MessageCancelled {
            message_id: "held".into()
        }]
    );
    assert_eq!(
        messages.withdrawal(
            &json!({"type":"control_response","response":{"request_id":"gent-interrupt-1"}})
        ),
        None
    );
}

#[test]
fn a_prompt_starts_on_its_lifecycle_and_is_settled_by_the_result_that_lists_it() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt-1");
    assert_eq!(lifecycle(&mut messages, "prompt-1", "queued"), []);
    assert_eq!(
        lifecycle(&mut messages, "prompt-1", "started"),
        [ClaudeRunnerEffect::MessageStarted {
            message_id: "prompt-1".into()
        }]
    );
    assert_eq!(lifecycle(&mut messages, "prompt-1", "started"), []);
    assert_eq!(messages.turn_started(&init()), []);
    assert_eq!(
        messages.result(&result(&["prompt-1"], false)),
        turn_result(&["prompt-1"], false)
    );
    assert_eq!(lifecycle(&mut messages, "prompt-1", "completed"), []);
    assert_eq!(
        messages.turn_started(&init()),
        [ClaudeRunnerEffect::ContinuationStarted]
    );
}

#[test]
fn a_prompt_written_as_a_continuation_starts_is_folded_into_that_continuation_result() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt-2");
    assert_eq!(lifecycle(&mut messages, "prompt-2", "queued"), []);
    assert_eq!(
        messages.turn_started(&init()),
        [ClaudeRunnerEffect::ContinuationStarted]
    );
    assert_eq!(
        lifecycle(&mut messages, "prompt-2", "started"),
        [ClaudeRunnerEffect::MessageStarted {
            message_id: "prompt-2".into()
        }]
    );
    assert_eq!(
        messages.result(&result(&["prompt-2"], true)),
        turn_result(&["prompt-2"], true)
    );
}

#[test]
fn a_continuation_result_without_user_messages_owns_no_prompt() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt-3");
    assert_eq!(
        messages.result(&json!({"type":"result","subtype":"success","user_message_uuids":null,"origin":{"kind":"task-notification"}})),
        turn_result(&[], true)
    );
    assert_eq!(
        lifecycle(&mut messages, "prompt-3", "started"),
        [ClaudeRunnerEffect::MessageStarted {
            message_id: "prompt-3".into()
        }]
    );
}

#[test]
fn a_queued_message_cancelled_before_it_started_is_reported_once() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt-4");
    messages.write("prompt-5");
    assert_eq!(
        lifecycle(&mut messages, "prompt-4", "started"),
        [ClaudeRunnerEffect::MessageStarted {
            message_id: "prompt-4".into()
        }]
    );
    assert_eq!(lifecycle(&mut messages, "prompt-4", "cancelled"), []);
    assert_eq!(
        lifecycle(&mut messages, "prompt-5", "cancelled"),
        [ClaudeRunnerEffect::MessageCancelled {
            message_id: "prompt-5".into()
        }]
    );
    assert_eq!(lifecycle(&mut messages, "prompt-5", "cancelled"), []);
    assert_eq!(
        messages.result(&result(&[], false)),
        turn_result(&["prompt-4"], false)
    );
}

#[test]
fn every_write_of_a_prompt_carries_a_uuid_claude_has_never_seen() {
    assert_ne!(super::fresh_uuid(), super::fresh_uuid());
}

#[test]
fn a_report_for_a_later_message_starts_every_message_written_before_it() {
    let mut messages = WrittenMessages::default();
    messages.write("prompt");
    for message_id in ["two", "three", "four", "five"] {
        messages.join(message_id);
    }
    lifecycle(&mut messages, "prompt", "started");
    lifecycle(&mut messages, "three", "cancelled");
    let started = |message_id: &str| ClaudeRunnerEffect::MessageStarted {
        message_id: message_id.into(),
    };
    assert_eq!(
        lifecycle(&mut messages, "four", "started"),
        [started("two"), started("four")]
    );
    assert_eq!(messages.session(true), [message_uuid("five")]);
}

#[test]
fn a_written_prompt_is_withdrawn_once_by_its_uuid_and_never_after_claude_started_it() {
    let mut messages = WrittenMessages::default();
    messages.write("taken");
    messages.write("queued");
    assert_eq!(messages.withdraw("absent"), None);
    assert_eq!(messages.withdraw("queued"), Some(message_uuid("queued")));
    assert_eq!(messages.withdraw("queued"), None);
    lifecycle(&mut messages, "taken", "started");
    assert_eq!(messages.withdraw("taken"), None);
    assert_eq!(
        lifecycle(&mut messages, "queued", "cancelled"),
        [ClaudeRunnerEffect::MessageCancelled {
            message_id: "queued".into()
        }]
    );
}

#[test]
fn the_withdraw_frame_is_claudes_cancel_async_message_for_that_uuid() {
    let frame: Value =
        serde_json::from_slice(&crate::claude_runner::input::withdraw_frame("u-1")).unwrap();
    assert_eq!(
        frame,
        json!({"type":"control_request","request_id":"gent-withdraw-u-1",
               "request":{"subtype":"cancel_async_message","message_uuid":"u-1"}})
    );
}
