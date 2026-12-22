use gent_types::{AgentChatConversationId, FrozenConversationContext};

use super::{ClaurstSessionBinding, ClaurstSourceId, ClaurstStartRequest, ClaurstSubmitRequest};

fn request() -> ClaurstStartRequest {
    ClaurstStartRequest {
        run_id: "run-1".into(),
        source_id: ClaurstSourceId("source-1".into()),
        turn_id: "turn-1".into(),
        prompt: "continue".into(),
        context: FrozenConversationContext::cleared(AgentChatConversationId("chat-1".into())),
        attachments: vec![],
    }
}

#[test]
fn start_input_accepts_only_complete_gent_owned_values() {
    assert!(request().validate().is_ok());
    let mut invalid = request();
    invalid.prompt = " ".into();
    assert!(invalid.validate().is_err());
}

#[test]
fn follow_up_input_requires_its_bound_private_session() {
    let mut request = ClaurstSubmitRequest {
        binding: ClaurstSessionBinding {
            run_id: "run-1".into(),
            source_id: ClaurstSourceId("source-1".into()),
            opaque_session_id: "private-session-1".into(),
        },
        turn_id: "turn-2".into(),
        prompt: "continue".into(),
        attachments: vec![],
    };
    assert!(request.validate().is_ok());
    request.binding.opaque_session_id = String::new();
    assert!(request.validate().is_err());
}
