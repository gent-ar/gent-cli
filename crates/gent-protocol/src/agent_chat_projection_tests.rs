use super::{
    AGENT_CHAT_PROJECTION_CAPABILITY, AgentChatProjectionDelta, AgentChatProjectionFrame,
    ProjectionCursor, ProjectionRecordKind,
};
use gent_types::{NormalizedTranscriptEvent, NormalizedTranscriptKind};
use serde_json::json;

#[test]
fn projection_frames_preserve_request_and_cursor_identity() {
    let frame = AgentChatProjectionFrame::FollowConversation {
        request_id: "request-1".into(),
        conversation_id: "conversation-1".into(),
        after_cursor: ProjectionCursor { value: 7 },
        bounded_through: None,
    };
    assert_eq!(AGENT_CHAT_PROJECTION_CAPABILITY, "agent-chat-projection-v1");
    assert_eq!(
        serde_json::to_value(frame).expect("frame serializes"),
        json!({
            "type": "followConversation",
            "body": {
                "requestId": "request-1",
                "conversationId": "conversation-1",
                "afterCursor": { "value": 7 }
            }
        })
    );
}

#[test]
fn transcript_delta_frames_keep_their_unboxed_wire_shape() {
    let frame = AgentChatProjectionFrame::Delta {
        request_id: "request-1".into(),
        delta: AgentChatProjectionDelta::Transcript {
            cursor: ProjectionCursor { value: 240 },
            event: Box::new(NormalizedTranscriptEvent {
                cursor: 240,
                event_id: "event-240".into(),
                turn_id: "turn-9".into(),
                run_id: "run-1".into(),
                kind: NormalizedTranscriptKind::AssistantMessage,
                text: "Latest reply".into(),
                is_partial: false,
                failure_code: None,
                resets_at: None,
                recorded_at_unix_ms: None,
                origin: None,
                attachments: Vec::new(),
            }),
        },
    };
    assert_eq!(
        serde_json::to_string(&frame).expect("frame serializes"),
        concat!(
            r#"{"type":"delta","body":{"requestId":"request-1","delta":{"type":"transcript","#,
            r#""body":{"cursor":{"value":240},"event":{"cursor":240,"eventId":"event-240","#,
            r#""turnId":"turn-9","runId":"run-1","kind":"assistantMessage","#,
            r#""text":"Latest reply","isPartial":false}}}}}"#
        )
    );
}

#[test]
fn an_unreadable_record_is_one_typed_delta_at_its_cursor() {
    let frame = AgentChatProjectionFrame::Delta {
        request_id: "request-1".into(),
        delta: AgentChatProjectionDelta::UnreadableRecord {
            cursor: ProjectionCursor { value: 11004 },
            record_kind: ProjectionRecordKind::Lifecycle,
        },
    };
    assert_eq!(
        serde_json::to_value(frame).expect("frame serializes"),
        json!({
            "type": "delta",
            "body": {
                "requestId": "request-1",
                "delta": {
                    "type": "unreadableRecord",
                    "body": { "cursor": { "value": 11004 }, "recordKind": "lifecycle" }
                }
            }
        })
    );
}

#[test]
fn projection_frames_reject_unknown_fields() {
    let frame = json!({
        "type": "conversationSnapshotRequest",
        "body": {
            "requestId": "request-1",
            "conversationId": "conversation-1",
            "transcriptLimit": 20,
            "activityLimit": 20,
            "provider": "claude"
        }
    });
    assert!(serde_json::from_value::<AgentChatProjectionFrame>(frame).is_err());
}

#[test]
fn a_tool_output_page_and_a_bounded_follow_have_stable_wire_shapes() {
    let request: AgentChatProjectionFrame = serde_json::from_value(json!({
        "type": "toolOutputRequest",
        "body": {"requestId": "r", "conversationId": "c", "toolUseId": "t", "offset": 65_536, "limit": 1_048_576}
    }))
    .unwrap();
    assert!(matches!(
        request,
        AgentChatProjectionFrame::ToolOutputRequest {
            offset: 65_536,
            limit: 1_048_576,
            ..
        }
    ));
    let page = AgentChatProjectionFrame::ToolOutputPage {
        request_id: "r".into(),
        conversation_id: "c".into(),
        tool_use_id: "t".into(),
        offset: 0,
        text: "out".into(),
        total_bytes: 3,
        next_offset: None,
    };
    assert_eq!(
        serde_json::to_value(page).unwrap(),
        json!({"type": "toolOutputPage", "body": {"requestId": "r", "conversationId": "c", "toolUseId": "t", "offset": 0, "text": "out", "totalBytes": 3, "nextOffset": null}})
    );
    let follow: AgentChatProjectionFrame = serde_json::from_value(json!({
        "type": "followConversation",
        "body": {"requestId": "r", "conversationId": "c", "afterCursor": {"value": 4}, "boundedThrough": {"value": 9}}
    }))
    .unwrap();
    assert!(matches!(
        follow,
        AgentChatProjectionFrame::FollowConversation {
            bounded_through: Some(ProjectionCursor { value: 9 }),
            ..
        }
    ));
}
