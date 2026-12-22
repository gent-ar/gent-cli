use gent_ports::ConversationHistoryLedger;
use gent_store::SqliteLedger;
use gent_types::NormalizedTranscriptKind;

#[allow(dead_code)]
#[path = "restart_settlement/support.rs"]
mod support;

use support::{conversation, prompt_turn};

fn transcript(path: &std::path::Path, turn: &str, rows: &[(&str, &str, bool)]) {
    let connection = rusqlite::Connection::open(path).unwrap();
    for (index, (kind, text, partial)) in rows.iter().enumerate() {
        connection
            .execute(
                "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) VALUES ('conversation-top', ?1, ?2, ?3, 'run-top', ?4, ?5, ?6)",
                rusqlite::params![index + 2, format!("event-{index}"), turn, kind, text, partial],
            )
            .unwrap();
    }
}

fn opened(rows: &[(&str, &str, bool)]) -> (tempfile::TempDir, SqliteLedger) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "top", 1);
    let turn = prompt_turn(&ledger, "top");
    transcript(&path, &turn, rows);
    (directory, ledger)
}

#[test]
fn pages_walk_back_from_the_newest_entry_to_the_beginning_without_gaps_or_repeats() {
    let text = "x".repeat(400);
    let rows = vec![("assistantMessage", text.as_str(), false); 7];
    let (_directory, ledger) = opened(&rows);
    let mut ordinals = Vec::new();
    let mut before = None;
    loop {
        let page = ledger
            .conversation_history_page("conversation-top", before, 1024)
            .unwrap();
        assert!(
            page.entries
                .iter()
                .map(|entry| entry.text.len())
                .sum::<usize>()
                <= 1024
        );
        let mut read: Vec<_> = page.entries.iter().map(|entry| entry.ordinal).collect();
        assert!(read.is_sorted());
        read.append(&mut ordinals);
        ordinals = read;
        before = page.earlier_before_ordinal;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(ordinals, (1..=8).collect::<Vec<_>>());
}

#[test]
fn thinking_and_superseded_partial_text_are_left_out() {
    let (_directory, ledger) = opened(&[
        ("thinking", "secret", false),
        ("assistantMessage", "hel", true),
        ("assistantMessage", "hello", false),
    ]);
    let page = ledger
        .conversation_history_page("conversation-top", None, 1024)
        .unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|entry| (entry.kind, entry.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (NormalizedTranscriptKind::UserMessage, "hello"),
            (NormalizedTranscriptKind::AssistantMessage, "hello"),
        ]
    );
    assert_eq!(page.earlier_before_ordinal, None);
}

#[test]
fn an_entry_larger_than_a_page_is_cut_and_marked_instead_of_blocking_the_walk() {
    let long = "é".repeat(2000);
    let (_directory, ledger) = opened(&[("toolActivity", &long, false)]);
    let page = ledger
        .conversation_history_page("conversation-top", None, 1025)
        .unwrap();
    assert_eq!(page.entries.len(), 1);
    assert!(page.entries[0].truncated);
    assert_eq!(page.entries[0].text.len(), 1024);
    assert_eq!(page.earlier_before_ordinal, Some(2));
}
