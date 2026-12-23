use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection,
    FrozenConversationContext, RunVersionLock,
};

use super::{
    ClaudeRunStart, ClaudeRunnerError,
    input::{follow_up_input_frame, input_frame},
};
use crate::claude_turn_options::ClaudeTurnOptions;

#[test]
fn fresh_claude_context_cannot_resume_a_native_session() {
    let start = ClaudeRunStart {
        fresh_context: Some(FrozenConversationContext::cleared(AgentChatConversationId(
            "conversation".into(),
        ))),
        intent: crate::launch_spec::LaunchIntent::Resume {
            session_id: "native-session".into(),
        },
        ..start()
    };
    assert!(matches!(
        input_frame(&start, "uuid"),
        Err(ClaudeRunnerError::InvalidPrompt)
    ));
}

#[test]
fn cleared_fresh_claude_context_uses_no_native_session_field() {
    let start = ClaudeRunStart {
        fresh_context: Some(FrozenConversationContext::cleared(AgentChatConversationId(
            "conversation".into(),
        ))),
        ..start()
    };
    let value: serde_json::Value =
        serde_json::from_slice(&input_frame(&start, "uuid").unwrap()).unwrap();
    assert!(value.get("session_id").is_none());
    assert!(
        value["message"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("prompt")
    );
}

#[test]
fn claude_input_keeps_image_blocks_after_the_text_prompt() {
    let start = ClaudeRunStart {
        content: vec![
            serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"YWJj"}}),
        ],
        ..start()
    };
    let value: serde_json::Value =
        serde_json::from_slice(&input_frame(&start, "uuid").unwrap()).unwrap();
    assert_eq!(value["message"]["content"][0]["type"], "text");
    assert_eq!(value["message"]["content"][1]["type"], "image");
    assert_eq!(
        value["message"]["content"][1]["source"],
        serde_json::json!({"type":"base64","media_type":"image/png","data":"YWJj"})
    );
}

#[test]
fn follow_up_input_is_a_new_user_frame_without_a_resume_session() {
    let frame = follow_up_input_frame(
        "message-2",
        "next prompt",
        &[serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"YWJj"}})],
    )
    .unwrap();
    assert!(frame.ends_with(b"\n"));
    let value: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(value["type"], "user");
    assert!(value.get("session_id").is_none());
    assert_eq!(value["message"]["content"][0]["type"], "text");
    assert_eq!(value["message"]["content"][1]["type"], "image");
}

fn start() -> ClaudeRunStart {
    ClaudeRunStart {
        home: crate::ProviderHome::Default,
        run_id: "run".into(),
        message_id: "message".into(),
        lock: RunVersionLock {
            provider: "claude".into(),
            canonical_path: "/locked/claude".into(),
            file_identity: "1:2".into(),
            digest_sha256: "a".repeat(64),
            version: "1".into(),
            compatibility_entry: "entry".into(),
        },
        prompt: "prompt".into(),
        content: Vec::new(),
        turn_options: ClaudeTurnOptions::from_selection(&AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "claude-sonnet".into(),
            effort: AgentChatEffort::High,
            mode: AgentChatMode::Ask,
        })
        .unwrap(),
        fresh_context: None,
        intent: crate::launch_spec::LaunchIntent::Start,
        workspace_root: "/workspace".into(),
        workspace_access: gent_types::SandboxWorkspaceAccess::ReadOnly,
        mcp_config: None,
    }
}

#[test]
fn every_user_frame_carries_its_uuid_and_a_prompt_without_an_id_is_refused() {
    let uuid_of = |frame: Vec<u8>| {
        serde_json::from_slice::<serde_json::Value>(&frame).unwrap()["uuid"].clone()
    };
    assert_eq!(uuid_of(input_frame(&start(), "first").unwrap()), "first");
    assert_eq!(
        uuid_of(follow_up_input_frame("second", "next", &[]).unwrap()),
        "second"
    );
    let missing = ClaudeRunStart {
        message_id: String::new(),
        ..start()
    };
    assert!(matches!(
        input_frame(&missing, "uuid"),
        Err(ClaudeRunnerError::InvalidPrompt)
    ));
}

#[test]
fn a_warm_process_first_input_matches_the_cold_launch_frame() {
    let fresh = start();
    let mut resumed = start();
    resumed.intent = crate::launch_spec::LaunchIntent::Resume {
        session_id: "session-1".into(),
    };

    assert_eq!(
        follow_up_input_frame("uuid", &fresh.prompt, &[]).unwrap(),
        input_frame(&fresh, "uuid").unwrap()
    );
    assert_eq!(
        super::input::resumed_first_input_frame("uuid", &resumed.prompt, &[], "session-1").unwrap(),
        input_frame(&resumed, "uuid").unwrap()
    );
}
