use super::*;
use gent_protocol::ConversationStatusFrame;
use gent_types::{ConversationActivityFact, ConversationActivityPage, ConversationActivityScope};

fn scope(cursor: u64) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: "conversation-1".into(),
        run_id: "running-run".into(),
        turn_id: "queued-turn".into(),
        host_epoch: HostEpoch(1),
        cursor,
    }
}

fn queued(cursor: u64, message_id: &str) -> ConversationActivityFact {
    ConversationActivityFact::PromptQueued {
        scope: scope(cursor),
        message_id: message_id.into(),
        queue_delivery: None,
        cancelable: None,
    }
}

fn requested(cursor: u64, message_id: &str) -> ConversationActivityFact {
    ConversationActivityFact::PromptSteerRequested {
        scope: scope(cursor),
        message_id: message_id.into(),
        receipt_id: "outstanding".into(),
    }
}

async fn reply_status(listener: &UnixListener) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let _ = read_frame(&mut stream).await.unwrap();
    write_frame(
        &mut stream,
        &WireFrame::Negotiated(Negotiated {
            protocol: PROTOCOL_MAX,
            capabilities: CapabilitySet(vec![gent_protocol::CONVERSATION_STATUS_CAPABILITY.into()]),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_json_frame(&mut stream).await.unwrap(),
        ConversationStatusFrame::Request { conversation_id } if conversation_id == "conversation-1"
    ));
    write_json_frame(
        &mut stream,
        &ConversationStatusFrame::Status(gent_types::ConversationStatus {
            conversation_id: "conversation-1".into(),
            runs: vec![gent_types::ConversationRunStatus {
                run_id: "running-run".into(),
                parent_run_id: None,
                provider: "codex".into(),
                active_turn_id: None,
                live_status: None,
            }],
        }),
    )
    .await
    .unwrap();
}

async fn reply_activity(listener: &UnixListener, facts: Vec<ConversationActivityFact>) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let _ = read_frame(&mut stream).await.unwrap();
    write_frame(
        &mut stream,
        &WireFrame::Negotiated(Negotiated {
            protocol: PROTOCOL_MAX,
            capabilities: CapabilitySet(vec![
                gent_protocol::CONVERSATION_ACTIVITY_CAPABILITY.into(),
            ]),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_json_frame(&mut stream).await.unwrap(),
        gent_protocol::ConversationActivityFrame::Request { run_id, .. } if run_id == "running-run"
    ));
    write_json_frame(
        &mut stream,
        &gent_protocol::ConversationActivityFrame::Facts(ConversationActivityPage {
            facts,
            next_after_cursor: None,
        }),
    )
    .await
    .unwrap();
}

async fn steer(listener: &UnixListener, expected_message: &str, reject: bool) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let _ = read_frame(&mut stream).await.unwrap();
    write_frame(
        &mut stream,
        &WireFrame::Negotiated(Negotiated {
            protocol: PROTOCOL_MAX,
            capabilities: capabilities(),
        }),
    )
    .await
    .unwrap();
    let AgentChatIntentFrame::SteerQueuedPrompt {
        request_id,
        receipt_id,
        conversation_id,
        message_id,
    } = read_json_frame(&mut stream).await.unwrap()
    else {
        panic!("expected steer intent");
    };
    assert_eq!(message_id, expected_message);
    if reject {
        write_frame(
            &mut stream,
            &WireFrame::Error {
                code: "queuedPromptNotSteerable".into(),
                message: "the prompt was canceled".into(),
            },
        )
        .await
        .unwrap();
    } else {
        write_json_frame(
            &mut stream,
            &AgentChatIntentFrame::QueuedPromptSteered {
                request_id,
                receipt: receipt(receipt_id),
                conversation_id,
                message_id,
            },
        )
        .await
        .unwrap();
    }
}

async fn run_steer(
    directory: &tempfile::TempDir,
    message_id: Option<&str>,
) -> Result<Vec<AgentChatIntentFrame>, Box<dyn std::error::Error>> {
    super::super::steer(
        Some(directory.path().into()),
        true,
        super::super::SteerArgs {
            conversation_id: "conversation-1".into(),
            message_id: message_id.map(str::to_owned),
        },
    )
    .await
}

#[tokio::test]
async fn a_named_prompt_is_sent_now_without_asking_which_turn_runs() {
    let directory = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(directory.path().join("gentd.sock")).unwrap();
    let server = tokio::spawn(async move { steer(&listener, "queued-message", false).await });
    let replies = run_steer(&directory, Some("queued-message")).await.unwrap();
    assert_eq!(replies.len(), 1);
    server.await.unwrap();
}

#[tokio::test]
async fn a_prompt_that_no_longer_exists_is_refused_once() {
    let directory = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(directory.path().join("gentd.sock")).unwrap();
    let server = tokio::spawn(async move {
        steer(&listener, "canceled-message", true).await;
        listener
    });
    let error = run_steer(&directory, Some("canceled-message"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("queuedPromptNotSteerable"));
    let listener = server.await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn steering_everything_sends_the_waiting_prompts_even_when_no_turn_runs() {
    let directory = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(directory.path().join("gentd.sock")).unwrap();
    let server = tokio::spawn(async move {
        reply_status(&listener).await;
        reply_activity(
            &listener,
            vec![
                queued(1, "A"),
                queued(2, "B"),
                queued(3, "C"),
                requested(4, "B"),
            ],
        )
        .await;
        steer(&listener, "A", false).await;
        steer(&listener, "C", false).await;
    });
    let replies = run_steer(&directory, None).await.unwrap();
    assert_eq!(replies.len(), 2);
    server.await.unwrap();
}
