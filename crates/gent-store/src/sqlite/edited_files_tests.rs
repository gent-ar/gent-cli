use gent_ports::{AgentChatReadLedger, ConversationSummaryLedger};
use gent_types::{
    ConversationActivityFact, ConversationActivityScope, HostEpoch, ToolActivity, ToolPhase,
};
use serde_json::{Value, json};

use crate::SqliteLedger;
use crate::sqlite::normalized_session_ledger_tests::{batch, prepare};

fn call(
    ledger: &SqliteLedger,
    turn: &str,
    number: u32,
    name: &str,
    input: Value,
    phase: ToolPhase,
) {
    let mut input_batch = batch(turn.into());
    input_batch.activity_event_id = Some(format!("fact-{number}"));
    input_batch.activity = Some(ConversationActivityFact::ToolActivity {
        scope: ConversationActivityScope {
            conversation_id: "conversation-a".into(),
            run_id: "run-a".into(),
            turn_id: turn.into(),
            host_epoch: HostEpoch(1),
            cursor: 0,
        },
        activity: ToolActivity {
            tool_use_id: format!("call-{number}"),
            tool_name: name.into(),
            phase,
            input: Some(input),
            output_digest: None,
            parent_tool_use_id: None,
        },
    });
    let mut connection = ledger.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    crate::sqlite::normalized_session_activity::append(&transaction, &input_batch).unwrap();
    transaction.commit().unwrap();
}

fn summaries(ledger: &SqliteLedger) -> i64 {
    ledger
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'summary'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn the_summary_lists_files_the_run_edited_newest_first_within_its_bound() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn = prepare(&ledger);
    let edited = |ledger: &SqliteLedger| {
        ledger
            .read_agent_chat_summary("conversation-a")
            .unwrap()
            .edited_files
    };
    assert!(edited(&ledger).is_empty());
    call(
        &ledger,
        &turn,
        1,
        "Edit",
        json!({"file_path": "/workspace-a/src/main.rs"}),
        ToolPhase::Started,
    );
    call(
        &ledger,
        &turn,
        2,
        "Bash",
        json!({"command": "rm /workspace-a/gone.rs"}),
        ToolPhase::Started,
    );
    call(
        &ledger,
        &turn,
        3,
        "Write",
        json!({"file_path": "/elsewhere/notes.md"}),
        ToolPhase::Started,
    );
    call(
        &ledger,
        &turn,
        4,
        "Write",
        json!({"file_path": "/workspace-a/refused.rs"}),
        ToolPhase::Failed,
    );
    let before = summaries(&ledger);
    call(
        &ledger,
        &turn,
        5,
        "fileChange",
        json!({"changes": [{"path": "/workspace-a/lib.rs"}]}),
        ToolPhase::Started,
    );
    assert!(summaries(&ledger) > before);
    let repeated = summaries(&ledger);
    call(
        &ledger,
        &turn,
        6,
        "Edit",
        json!({"file_path": "/workspace-a/src/main.rs"}),
        ToolPhase::Started,
    );
    assert_eq!(summaries(&ledger), repeated);
    call(
        &ledger,
        &turn,
        7,
        "Write",
        json!({"file_path": "\\workspace-a\\win\\x.rs"}),
        ToolPhase::Started,
    );
    assert_eq!(
        edited(&ledger),
        ["win/x.rs", "lib.rs", "/elsewhere/notes.md", "src/main.rs"]
    );
    for number in 0..60 {
        call(
            &ledger,
            &turn,
            100 + number,
            "Write",
            json!({"file_path": format!("/workspace-a/many/{number}.rs")}),
            ToolPhase::Started,
        );
    }
    let bounded = edited(&ledger);
    assert_eq!(bounded.len(), 50);
    assert_eq!(bounded[0], "many/59.rs");
}

#[cfg(windows)]
#[test]
fn windows_paths_are_relative_whatever_their_case_separators_or_verbatim_prefix() {
    assert_eq!(
        super::relative(r"x:\Dev\Repo\src\a.rs", Some(r"\\?\X:\dev\repo")),
        "src/a.rs"
    );
}

#[test]
fn edits_of_turns_a_restore_hid_leave_the_list_and_a_later_edit_brings_the_file_back() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn = prepare(&ledger);
    let edited = || {
        ledger
            .read_agent_chat_summary("conversation-a")
            .unwrap()
            .edited_files
    };
    call(
        &ledger,
        &turn,
        1,
        "Edit",
        json!({"file_path": "/workspace-a/kept.rs"}),
        ToolPhase::Started,
    );
    call(
        &ledger,
        "undone-turn",
        2,
        "Write",
        json!({"file_path": "/workspace-a/undone.rs"}),
        ToolPhase::Started,
    );
    assert_eq!(edited(), ["undone.rs", "kept.rs"]);
    ledger
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES ('undone-turn', 'conversation-a')",
            [],
        )
        .unwrap();
    assert_eq!(edited(), ["kept.rs"]);
    let before = summaries(&ledger);
    call(
        &ledger,
        &turn,
        3,
        "Write",
        json!({"file_path": "/workspace-a/undone.rs"}),
        ToolPhase::Started,
    );
    assert!(summaries(&ledger) > before);
    assert_eq!(edited(), ["undone.rs", "kept.rs"]);
}

#[test]
fn a_summary_counts_each_file_a_turn_read_or_edited_once() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn = prepare(&ledger);
    for (number, name, path) in [
        (1, "Read", "/w/a"),
        (2, "Read", "/w/a"),
        (3, "Edit", "/w/a"),
        (4, "Read", "/w/b"),
        (5, "Write", "/w/c"),
        (6, "Grep", "/w/d"),
    ] {
        let input = json!({"file_path": path});
        call(&ledger, &turn, number, name, input, ToolPhase::Completed);
    }
    let files = |turns: &[String]| ledger.summary_files("conversation-a", turns).unwrap();
    assert_eq!(files(std::slice::from_ref(&turn)), 3);
    assert_eq!(files(&["another".into()]), 0);
}
