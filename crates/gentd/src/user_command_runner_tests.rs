use std::time::{Duration, Instant};

use gent_ports::AgentChatWorkspaceLedger;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatProvider, AgentChatRunId, AgentChatSelection, HostEpoch, ReceiptId, WorkPhase,
    WorkspaceRecord,
};
use serde_json::Value;

use super::output::OUTPUT_TAIL_BYTES;
use super::{Output, UserCommandLaunch, UserCommands, end};

pub(super) const CONVERSATION: &str = "conversation";

pub(super) fn ledger(workspace: &std::path::Path) -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(CONVERSATION.into()),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "runner".into(),
                canonical_path: workspace.to_string_lossy().into_owned(),
            },
        )
        .unwrap();
    ledger
}

pub(super) fn launch(
    commands: &UserCommands,
    ledger: &SqliteLedger,
    receipt: &str,
    command: &str,
    workspace: &std::path::Path,
) {
    let started = ledger
        .start_user_command(
            &ReceiptId(receipt.into()),
            HostEpoch(1),
            &AgentChatConversationId(CONVERSATION.into()),
            command,
        )
        .unwrap();
    commands.run(
        ledger.clone(),
        UserCommandLaunch {
            conversation_id: CONVERSATION.into(),
            command_id: started.command_id,
            command: command.into(),
            workspace_path: Some(workspace.to_path_buf()),
        },
    );
}

pub(super) fn facts(ledger: &SqliteLedger, command_id: &str) -> Vec<Value> {
    let mut cursor = 0;
    let mut facts = Vec::new();
    loop {
        let page = gent_ports::AgentChatProjectionLedger::agent_chat_projection_page(
            ledger,
            &AgentChatConversationId(CONVERSATION.into()),
            cursor,
            100,
        )
        .unwrap();
        for event in &page.events {
            let activity = &event.payload["activity"];
            if activity["commandId"] == command_id {
                facts.push(activity.clone());
            }
        }
        match page.next_after_cursor {
            Some(next) => cursor = next,
            None => return facts,
        }
    }
}

pub(super) fn ended(ledger: &SqliteLedger, command_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(end) = facts(ledger, command_id)
            .into_iter()
            .find(|fact| fact["type"] == "userCommand" && fact["phase"] != "running")
        {
            return end;
        }
        assert!(Instant::now() < deadline, "the command never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_command_that_exits_zero_ends_done_with_what_it_printed() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        "echo hello",
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "done", "{end}");
    assert_eq!(end["exitCode"], 0);
    assert_eq!(end["output"].as_str().unwrap().trim(), "hello");
}

#[test]
fn a_command_that_exits_non_zero_ends_failed_with_its_exit_code_and_stderr() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        "echo broken 1>&2 && exit 3",
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "failed", "{end}");
    assert_eq!(end["exitCode"], 3);
    assert_eq!(end["output"].as_str().unwrap().trim(), "broken");
}

#[test]
fn a_command_runs_in_the_conversation_workspace() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("marker.txt"), "here").unwrap();
    let ledger = ledger(directory.path());
    let list = if cfg!(windows) { "dir /b" } else { "ls" };
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        list,
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    assert!(
        end["output"].as_str().unwrap().contains("marker.txt"),
        "{end}"
    );
}

#[test]
fn a_command_whose_shell_cannot_start_ends_failed_with_the_reason_and_no_exit_code() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    let missing = directory.path().join("missing");
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        "echo never",
        &missing,
    );
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "failed", "{end}");
    assert!(end.get("exitCode").is_none(), "{end}");
    assert!(
        end["output"]
            .as_str()
            .unwrap()
            .starts_with("The command could not start"),
        "{end}"
    );
}

#[test]
fn a_long_running_command_is_running_until_stopped_and_then_ends_interrupted() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    let commands = UserCommands::default();
    let wait = if cfg!(windows) {
        "echo started && ping -n 60 127.0.0.1 > NUL"
    } else {
        "echo started && sleep 60"
    };
    launch(&commands, &ledger, "c1", wait, directory.path());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !facts(&ledger, "c1")
        .iter()
        .any(|fact| fact["type"] == "userCommandOutput")
    {
        assert!(Instant::now() < deadline, "the command printed nothing");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        facts(&ledger, "c1")
            .iter()
            .all(|fact| fact["phase"] != "done")
    );
    let parts: String = facts(&ledger, "c1")
        .iter()
        .filter(|fact| fact["type"] == "userCommandOutput")
        .map(|fact| fact["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(parts.trim(), "started");
    let begun = Instant::now();
    commands.stop("c1");
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "interrupted", "{end}");
    assert!(begun.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_command_printing_more_than_the_tail_keeps_the_last_64_kib_and_counts_every_byte() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    let print = if cfg!(windows) {
        "for /L %i in (1,1,3000) do @echo line %i of a long command output"
    } else {
        "i=1; while [ $i -le 3000 ]; do echo \"line $i of a long command output\"; i=$((i+1)); done"
    };
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        print,
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    let output = end["output"].as_str().unwrap();
    assert!(output.len() <= OUTPUT_TAIL_BYTES);
    assert!(
        output
            .trim_end()
            .ends_with("line 3000 of a long command output"),
        "{}",
        &output[output.len() - 80..]
    );
    assert!(end["totalOutputBytes"].as_u64().unwrap() > OUTPUT_TAIL_BYTES as u64);
}

#[test]
fn the_tail_starts_and_parts_end_on_whole_utf8_characters() {
    let mut output = Output::default();
    let text = "é".repeat(OUTPUT_TAIL_BYTES);
    output.push(text.as_bytes());
    let (tail, total) = output.finish();
    assert_eq!(total, (OUTPUT_TAIL_BYTES * 2) as u64);
    assert!(tail.chars().all(|character| character == 'é'));
    assert_eq!(tail.len(), OUTPUT_TAIL_BYTES);
    let mut split = Output::default();
    let bytes = "aé".as_bytes();
    split.push(&bytes[..2]);
    assert_eq!(split.take_pending(), "a");
    split.push(&bytes[2..]);
    assert_eq!(split.take_pending(), "é");
    assert_eq!(split.take_pending(), "");
}

#[test]
fn the_end_phase_follows_the_exit_code_and_a_stop_wins() {
    let none = (String::new(), 0);
    assert_eq!(end(None, false, none.clone()).phase, WorkPhase::Failed);
    assert_eq!(end(None, true, none).phase, WorkPhase::Interrupted);
}
