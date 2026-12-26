use super::{CallerConversation, addressed, answer};
use gent_types::{LinkedConversations, conversation_names::qualified_name};

fn thread() -> LinkedConversations {
    let twin = |id: &str| qualified_name("storms", id);
    let chat = |id: &str, name: Option<String>| {
        serde_json::json!({
            "conversationId": id, "label": id, "name": name, "lastActivityUnixSeconds": 1
        })
    };
    serde_json::from_value(serde_json::json!({
        "name": "director",
        "parent": chat("parent-id", Some("planner".into())),
        "children": [
            chat("one", Some(twin("one"))),
            chat("two", Some(twin("two"))),
            chat("unnamed", None),
        ],
        "workspacePeers": [{"conversationId": "peer-id", "name": "tides", "lastActivityUnixSeconds": 1}],
    }))
    .unwrap()
}

#[test]
fn a_linked_chat_is_addressed_by_its_name_or_its_id() {
    let resolved = |target: &str| addressed(&thread(), target.into()).unwrap();
    assert_eq!(resolved("planner"), "parent-id");
    assert_eq!(resolved(&qualified_name("storms", "two")), "two");
    for id in ["parent-id", "one", "unnamed", "peer-id", "elsewhere"] {
        assert_eq!(resolved(id), id);
    }
}

#[test]
fn an_ambiguous_name_and_an_unlinked_chats_name_are_typed_refusals() {
    let refused = |target: &str| {
        let error = addressed(&thread(), target.into()).unwrap_err();
        error.code().unwrap().to_owned()
    };
    assert_eq!(refused("storms"), "conversationNameAmbiguous");
    assert_eq!(refused("tides"), "conversationNotLinked");
}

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

#[test]
fn a_run_cut_short_by_a_message_says_so_and_is_not_an_error() {
    let mut reply = serde_json::json!({"awaited": {
        "result": {"conversationId": "conversation-2", "phase": "active"},
        "timedOut": false,
        "messageWaiting": true
    }});
    let early = answer("sum".into(), &reply).unwrap();
    assert_eq!(early["messageWaiting"], true);
    assert!(early.get("error").is_none());
    reply["awaited"]["result"]["phase"] = "failed".into();
    assert_eq!(
        answer("sum".into(), &reply).unwrap()["error"]["code"],
        "conversationRunFailed"
    );
}
