use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptLedger, AgentChatReadLedger,
    AgentChatSelectionLedger, AgentChatWorkspaceLedger, TranscriptLedger, TurnFollowReader,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, AgentChatSelectionSwitch, ContextPolicy, HostEpoch,
    NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId, WorkspaceRecord,
};

fn ledger() -> (SqliteLedger, AgentChatConversationId, String, String) {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation_id = AgentChatConversationId("conversation-1".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("receipt-conversation".into()),
                idempotency_key: "conversation-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation_id.clone(),
                run_id: AgentChatRunId("run-1".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6".into(),
                    effort: AgentChatEffort::High,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    let prompt = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("prompt-1".into()),
            receipt_id: ReceiptId("receipt-prompt".into()),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: "hello".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    (
        ledger,
        conversation_id,
        prompt.message.turn_id,
        prompt.run_id.0,
    )
}

fn append(event_id: &str, turn_id: &str, run_id: &str, text: &str) -> NormalizedTranscriptAppend {
    NormalizedTranscriptAppend {
        event_id: event_id.into(),
        turn_id: turn_id.into(),
        run_id: run_id.into(),
        kind: NormalizedTranscriptKind::AssistantMessage,
        text: text.into(),
        is_partial: false,
    }
}

#[test]
fn append_assigns_conversation_cursor_and_exact_retries_are_idempotent() {
    let (ledger, conversation_id, turn_id, run_id) = ledger();
    let event = append("event-1", &turn_id, &run_id, "first");

    let first = ledger
        .append_normalized_transcript(&conversation_id, &event)
        .unwrap();
    let retry = ledger
        .append_normalized_transcript(&conversation_id, &event)
        .unwrap();

    assert_eq!(first, retry);
    assert_eq!(first.cursor, 2);
    let mut conflict = event;
    conflict.text = "changed".into();
    assert!(
        ledger
            .append_normalized_transcript(&conversation_id, &conflict)
            .is_err()
    );
    assert_eq!(
        ledger
            .normalized_transcript_page(&conversation_id, 0, 10)
            .unwrap()
            .events
            .len(),
        2
    );
}

#[test]
fn pages_are_bounded_cursor_ordered_and_available_through_the_read_port() {
    let (ledger, conversation_id, turn_id, run_id) = ledger();
    for (event_id, text) in [("event-1", "one"), ("event-2", "two"), ("event-3", "three")] {
        ledger
            .append_normalized_transcript(
                &conversation_id,
                &append(event_id, &turn_id, &run_id, text),
            )
            .unwrap();
    }

    let first = ledger
        .normalized_transcript_page(&conversation_id, 0, 2)
        .unwrap();
    assert_eq!(
        first
            .events
            .iter()
            .map(|item| item.cursor)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(first.next_after_cursor, Some(2));
    let second = ledger
        .read_agent_chat_transcript("conversation-1", first.next_after_cursor, 2)
        .unwrap();
    assert_eq!(
        second
            .events
            .iter()
            .map(|item| &item.text)
            .collect::<Vec<_>>(),
        vec!["two", "three"]
    );
    assert_eq!(second.next_after_cursor, None);
    assert!(
        ledger
            .normalized_transcript_page(&conversation_id, 0, 101)
            .is_err()
    );
}

#[test]
fn read_port_derives_public_selection_and_run_hierarchy_without_provider_session_data() {
    let (ledger, _, _, _) = ledger();
    let detail = ledger.read_agent_chat_detail("conversation-1").unwrap();

    assert_eq!(detail.summary.selection.provider, AgentChatProvider::Codex);
    assert_eq!(detail.runs.len(), 1);
    assert_eq!(detail.runs[0].run_id, "run-1");
    assert!(ledger.read_agent_chat_summary("missing").is_err());
}

#[test]
fn summary_tracks_the_current_provider_after_a_selection_switch() {
    let (ledger, conversation_id, _, run_id) = ledger();
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("receipt-switch".into()),
            idempotency_key: "switch-key".into(),
            host_epoch: HostEpoch(1),
            conversation_id: conversation_id.clone(),
            parent_run_id: AgentChatRunId(run_id),
            run_id: AgentChatRunId("run-2".into()),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "claude-sonnet".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Ask,
            },
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();

    let summary = ledger.read_agent_chat_summary(&conversation_id.0).unwrap();
    assert_eq!(summary.selection.provider, AgentChatProvider::Claude);
    assert_eq!(summary.selection.model, "claude-sonnet");
}

#[test]
fn projection_tail_is_the_latest_readable_window_at_the_latest_cursor() {
    let (ledger, conversation_id, turn_id, run_id) = ledger();
    for index in 0..150 {
        ledger
            .append_normalized_transcript(
                &conversation_id,
                &append(
                    &format!("history-{index}"),
                    &turn_id,
                    &run_id,
                    &format!("history {index}"),
                ),
            )
            .unwrap();
    }
    for (event_id, text, is_partial) in [
        ("delta-1", "Hel", true),
        ("delta-2", "lo", true),
        ("final", "Hello", false),
        ("live-1", "Stre", true),
        ("live-2", "aming", true),
    ] {
        let mut event = append(event_id, &turn_id, &run_id, text);
        event.is_partial = is_partial;
        ledger
            .append_normalized_transcript(&conversation_id, &event)
            .unwrap();
    }
    let mut latest = 0;
    loop {
        let page = ledger
            .agent_chat_projection_page(&conversation_id, latest, 100)
            .unwrap();
        latest = page.events.last().map_or(latest, |event| event.cursor);
        if page.next_after_cursor.is_none() {
            break;
        }
    }
    let tail = ledger
        .agent_chat_projection_tail(&conversation_id, 100, 100)
        .unwrap();
    assert_eq!(tail.cursor, latest);
    let texts = tail
        .transcript
        .iter()
        .map(|event| event.payload["text"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 100);
    assert!(tail.transcript_truncated);
    assert_eq!(texts[0], "history 53");
    assert_eq!(texts[96], "history 149");
    assert_eq!(&texts[97..], ["Hello", "Stre", "aming"]);
    assert!(
        tail.transcript
            .windows(2)
            .all(|pair| pair[0].cursor < pair[1].cursor)
    );
    assert!(tail.transcript.iter().all(|event| event.cursor <= latest));
    let short = ledger
        .agent_chat_projection_tail(&conversation_id, 2, 1)
        .unwrap();
    assert_eq!(short.cursor, latest);
    assert!(short.transcript_truncated);
    assert_eq!(short.activity_truncated, tail.activity.len() > 1);
    assert!(!tail.activity_truncated);
    assert_eq!(
        short
            .transcript
            .iter()
            .map(|event| event.payload["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Stre", "aming"]
    );
    assert!(
        ledger
            .agent_chat_projection_tail(&conversation_id, 0, 1)
            .is_err()
    );
}

#[test]
fn every_appended_event_carries_the_time_the_ledger_recorded_it() {
    let now = || {
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    };
    let (ledger, conversation_id, turn_id, run_id) = ledger();
    let before = now();
    let reply = ledger
        .append_normalized_transcript(
            &conversation_id,
            &append("event-1", &turn_id, &run_id, "hi"),
        )
        .unwrap();
    let recorded = reply.recorded_at_unix_ms.unwrap();
    assert!((before.saturating_sub(1)..=now() + 1).contains(&recorded));
    let page = ledger
        .normalized_transcript_page(&conversation_id, 0, 10)
        .unwrap();
    assert!(page.events[0].recorded_at_unix_ms.is_some());
    assert_eq!(page.events[1], reply);
    let projection = ledger
        .agent_chat_projection_page(&conversation_id, 0, 100)
        .unwrap();
    let projected = projection
        .events
        .iter()
        .find(|event| event.payload["eventId"] == "event-1")
        .unwrap();
    assert_eq!(projected.payload["recordedAtUnixMs"], recorded);
    let restored = ledger
        .agent_chat_projection_tail(&conversation_id, 100, 100)
        .unwrap();
    assert!(
        restored
            .transcript
            .iter()
            .all(|event| event.payload["recordedAtUnixMs"].is_u64())
    );
    let followed = ledger
        .turn_follow_page(&conversation_id.0, &run_id, &turn_id, 0, 10)
        .unwrap();
    assert!(followed.events.contains(&reply));
    assert!(
        followed
            .events
            .iter()
            .all(|event| event.recorded_at_unix_ms.is_some())
    );
}
