use std::fmt::Write;
use std::io::BufRead;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gent_types::{AgentChatConversationId, HostEpoch, ReceiptId};
use serde_json::Value;

use super::output::OUTPUT_TAIL_BYTES;
use super::tests::{CONVERSATION, ended, facts, launch, ledger};
use super::{UserCommandLaunch, UserCommands};

const RECORDED_PARTS_BYTES: usize = 1024 * 1024;
const OWNER: &str = "GENT_USER_COMMAND_OWNER";

fn parts(facts: &[Value]) -> Vec<String> {
    facts
        .iter()
        .filter(|fact| fact["type"] == "userCommandOutput")
        .map(|fact| fact["text"].as_str().unwrap().to_owned())
        .collect()
}

fn long_wait() -> &'static str {
    if cfg!(windows) {
        "ping -n 60 127.0.0.1 > NUL"
    } else {
        "sleep 60"
    }
}

#[cfg(windows)]
#[test]
fn a_quoted_program_path_with_spaces_and_quoted_arguments_runs_as_typed() {
    let directory = tempfile::tempdir().unwrap();
    let tools = directory.path().join("with space");
    std::fs::create_dir(&tools).unwrap();
    let tool = tools.join("tool.cmd");
    std::fs::write(&tool, "@echo [%~1]\r\n").unwrap();
    let ledger = ledger(directory.path());
    let command = format!("\"{}\" \"a b\"", tool.display());
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        &command,
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "done", "{end}");
    assert_eq!(end["output"].as_str().unwrap().trim(), "[a b]");
}

#[test]
fn non_ascii_output_is_recorded_as_the_characters_printed() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        "echo héllo wörld ñandú",
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    assert_eq!(
        end["output"].as_str().unwrap().trim(),
        "héllo wörld ñandú",
        "{end}"
    );
}

#[test]
fn what_a_quick_command_printed_is_recorded_as_parts_before_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        "echo hello",
        directory.path(),
    );
    ended(&ledger, "c1");
    let facts = facts(&ledger, "c1");
    assert_eq!(parts(&facts).concat().trim(), "hello", "{facts:?}");
    assert_eq!(facts.last().unwrap()["type"], "userCommand");
}

#[test]
fn a_flood_records_at_most_one_mib_of_contiguous_parts_and_ends_with_the_tail() {
    let directory = tempfile::tempdir().unwrap();
    let mut printed = String::new();
    for line in 0..120_000 {
        writeln!(printed, "line {line} of a flood").unwrap();
    }
    assert!(printed.len() > 2 * RECORDED_PARTS_BYTES);
    std::fs::write(directory.path().join("flood.txt"), &printed).unwrap();
    let ledger = ledger(directory.path());
    let print = if cfg!(windows) {
        "type flood.txt"
    } else {
        "cat flood.txt"
    };
    launch(
        &UserCommands::default(),
        &ledger,
        "c1",
        print,
        directory.path(),
    );
    let end = ended(&ledger, "c1");
    let parts = parts(&facts(&ledger, "c1"));
    let recorded = parts.concat();
    assert!(
        parts.iter().all(|part| part.len() <= OUTPUT_TAIL_BYTES),
        "a part is larger than 64 KiB"
    );
    assert_eq!(recorded.len(), RECORDED_PARTS_BYTES);
    assert!(
        printed.starts_with(&recorded),
        "the parts are not contiguous"
    );
    assert_eq!(
        end["totalOutputBytes"].as_u64().unwrap(),
        printed.len() as u64
    );
    let tail = end["output"].as_str().unwrap();
    assert!(tail.len() <= OUTPUT_TAIL_BYTES);
    assert!(printed.ends_with(tail), "the end output is not the tail");
}

#[test]
fn a_stop_that_arrives_before_the_process_is_registered_is_not_lost() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = ledger(directory.path());
    let commands = UserCommands::default();
    commands.stop("c1");
    let begun = Instant::now();
    launch(&commands, &ledger, "c1", long_wait(), directory.path());
    let end = ended(&ledger, "c1");
    assert_eq!(end["phase"], "interrupted", "{end}");
    assert!(begun.elapsed() < Duration::from_secs(20));
}

fn owned_command() {
    let directory = std::path::PathBuf::from(std::env::var_os(OWNER).unwrap());
    let groups = gent_drivers::process::groups::install(&directory.join("groups"))
        .unwrap()
        .0;
    let workspace = directory.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let ledger = ledger(&workspace);
    let started = ledger
        .start_user_command(
            &ReceiptId("c1".into()),
            HostEpoch(1),
            &AgentChatConversationId(CONVERSATION.into()),
            long_wait(),
        )
        .unwrap();
    UserCommands::default().run(
        ledger,
        UserCommandLaunch {
            conversation_id: CONVERSATION.into(),
            command_id: started.command_id,
            command: long_wait().into(),
            workspace_path: Some(workspace),
        },
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        if let Some(entry) = std::fs::read_dir(directory.join("groups"))
            .unwrap()
            .flatten()
            .next()
        {
            break entry.file_name().to_string_lossy().into_owned();
        }
        assert!(Instant::now() < deadline, "the command was never recorded");
        std::thread::sleep(Duration::from_millis(20));
    };
    println!("command-pid={pid}");
    if std::env::var_os("GENT_USER_COMMAND_CRASH").is_some() {
        std::thread::sleep(Duration::from_secs(120));
    }
    drop(groups);
}

fn alive(pid: &str) -> bool {
    if cfg!(windows) {
        let output = gent_types::hidden_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
    } else {
        gent_types::hidden_command("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

fn owner_outlives(crash: bool) -> bool {
    let directory = tempfile::tempdir().unwrap();
    let mut owner = gent_types::hidden_command(std::env::current_exe().unwrap());
    owner
        .args([
            "--exact",
            "user_command_runner::lifetime_tests::a_running_command_ends_with_its_owner",
            "--nocapture",
        ])
        .env(OWNER, directory.path())
        .stdout(Stdio::piped());
    if crash {
        owner.env("GENT_USER_COMMAND_CRASH", "1");
    }
    let mut owner = owner.spawn().unwrap();
    let mut lines = std::io::BufReader::new(owner.stdout.take().unwrap()).lines();
    let pid = lines
        .by_ref()
        .map_while(Result::ok)
        .find_map(|line| line.split("command-pid=").nth(1).map(str::to_owned))
        .expect("the owner never reported its command");
    if crash {
        assert!(alive(&pid), "the command was not running before the crash");
        owner.kill().unwrap();
    }
    lines.for_each(drop);
    owner.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    alive(&pid)
}

#[test]
fn a_running_command_ends_with_its_owner() {
    if std::env::var_os(OWNER).is_some() {
        owned_command();
        return;
    }
    assert!(
        !owner_outlives(false),
        "the command survived an orderly shutdown"
    );
    if cfg!(windows) {
        assert!(!owner_outlives(true), "the command survived a crash");
    }
}
