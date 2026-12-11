use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger,
    ConversationContentReader, LedgerError, TranscriptLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRejection,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, HostEpoch, MAX_PAGE_BYTES,
    MAX_PROMPT_BYTES, NormalizedTranscriptKind, ReceiptId, WorkspaceRecord,
};

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("receipt-conversation".into()),
                idempotency_key: "conversation-key".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation(),
                run_id: AgentChatRunId("run-1".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Claude,
                    model: "haiku".into(),
                    effort: AgentChatEffort::Low,
                    mode: AgentChatMode::Ask,
                },
            },
            &WorkspaceRecord {
                workspace_id: "workspace-1".into(),
                canonical_path: "/workspace".into(),
            },
        )
        .unwrap();
    ledger
}

fn conversation() -> AgentChatConversationId {
    AgentChatConversationId("conversation-1".into())
}

fn prompt(request_id: &str, text: String) -> AgentChatPromptCreate {
    AgentChatPromptCreate {
        request_id: AgentChatRequestId(request_id.into()),
        receipt_id: ReceiptId(format!("receipt-{request_id}")),
        host_epoch: HostEpoch(1),
        conversation_id: conversation(),
        disposition: AgentChatPromptDisposition::Send,
        text,
        attachment_ids: vec![],
        tool_source_ids: vec![],
    }
}

fn full_prompt(marker: char) -> String {
    format!("{}{marker}", "x".repeat(MAX_PROMPT_BYTES - 1))
}

#[test]
fn a_prompt_past_the_inline_limit_is_rejected_as_too_large_and_saves_nothing() {
    let ledger = ledger();
    assert!(matches!(
        ledger.save_agent_chat_prompt(&prompt("over", "y".repeat(MAX_PROMPT_BYTES + 1))),
        Err(LedgerError::Rejected(AgentChatRejection::PromptTooLarge))
    ));
    assert_eq!(AgentChatRejection::PromptTooLarge.code(), "promptTooLarge");
    assert!(
        ledger
            .normalized_transcript_page(&conversation(), 0, 10)
            .unwrap()
            .events
            .is_empty()
    );
}

#[test]
fn prompts_at_the_inline_limit_are_kept_whole_and_every_page_stays_within_its_budget() {
    let ledger = ledger();
    let texts = ['A', 'B', 'C', 'D', 'E', 'F'].map(full_prompt);
    for (index, text) in texts.iter().enumerate() {
        let saved = ledger
            .save_agent_chat_prompt(&prompt(&format!("long-{index}"), text.clone()))
            .unwrap();
        assert_eq!(&saved.message.text, text);
    }

    let mut transcript = Vec::new();
    let mut after = 0;
    loop {
        let page = ledger
            .normalized_transcript_page(&conversation(), after, 100)
            .unwrap();
        assert!(
            page.events
                .iter()
                .map(|event| event.text.len())
                .sum::<usize>()
                <= MAX_PAGE_BYTES
        );
        transcript.extend(page.events);
        match page.next_after_cursor {
            Some(cursor) => after = cursor,
            None => break,
        }
    }
    assert!(
        transcript
            .iter()
            .all(|event| event.kind == NormalizedTranscriptKind::UserMessage)
    );
    assert_eq!(
        transcript
            .iter()
            .map(|event| event.text.clone())
            .collect::<Vec<_>>(),
        texts
    );

    let mut projected = Vec::new();
    let mut after = 0;
    loop {
        let page = ledger
            .agent_chat_projection_page(&conversation(), after, 100)
            .unwrap();
        assert!(page.events.len() < 100);
        projected.extend(page.events);
        match page.next_after_cursor {
            Some(cursor) => after = cursor,
            None => break,
        }
    }
    let projected_texts = projected
        .iter()
        .filter_map(|event| event.payload.get("text").and_then(|text| text.as_str()))
        .filter(|text| text.len() == MAX_PROMPT_BYTES)
        .count();
    assert_eq!(projected_texts, texts.len());

    let tail = ledger
        .agent_chat_projection_tail(&conversation(), 100, 100)
        .unwrap();
    assert!(tail.transcript_truncated);
    assert!(!tail.transcript.is_empty() && tail.transcript.len() < texts.len());

    let mut content = Vec::new();
    let mut before = None;
    loop {
        let page = ledger
            .read_conversation_content(&conversation().0, before, 100)
            .unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_PAGE_BYTES + 4096);
        content.extend(page.entries.iter().map(|entry| entry.text.clone()));
        match page.next_before {
            Some(cursor) => before = Some(cursor.ordinal_for(&conversation().0).unwrap()),
            None => break,
        }
    }
    content.reverse();
    assert_eq!(content, texts);
}
