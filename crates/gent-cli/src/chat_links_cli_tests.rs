use super::{CallerConversation, answer};

#[test]
fn a_caller_is_one_opaque_conversation_identity() {
    let caller = CallerConversation("conversation-1".into());
    assert_eq!(caller.0, "conversation-1");
    assert_eq!(caller, CallerConversation("conversation-1".into()));
}

#[test]
fn a_finished_sub_agent_returns_its_answer_and_a_failed_one_a_typed_error() {
    let reply = |phase: &str, timed_out: bool| {
        serde_json::json!({"awaited": {
            "result": {"conversationId": "conversation-2", "phase": phase, "reply": "42"},
            "timedOut": timed_out
        }})
    };
    let done = answer("sum".into(), &reply("completed", false)).unwrap();
    assert_eq!(done["answer"], "42");
    assert!(done.get("error").is_none());
    let failed = answer("sum".into(), &reply("failed", false)).unwrap();
    assert_eq!(failed["error"]["code"], "conversationRunFailed");
    let stopped = answer("sum".into(), &reply("interrupted", false)).unwrap();
    assert_eq!(stopped["error"]["code"], "conversationRunInterrupted");
    let late = answer("sum".into(), &reply("active", true)).unwrap();
    assert_eq!(late["timedOut"], true);
    assert!(late.get("error").is_none());
}
