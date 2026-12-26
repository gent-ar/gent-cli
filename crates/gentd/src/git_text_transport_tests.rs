use std::{path::Path, time::Duration};

use gent_protocol::{
    WORKSPACE_GIT_CAPABILITY, WORKSPACE_GIT_TEXT_CAPABILITY, read_json_frame, write_json_frame,
};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{
    RuntimeFacade,
    agent_chat_checkpoint_api::{
        capture::support::{git, repository},
        turn_diff::transport_tests::{connect, exchange, runtime},
    },
    agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
    provider_accounts::test_support::{accounts, add},
    provider_executables::ProviderExecutables,
};

const PATIENCE: Duration = Duration::from_secs(60);
const TEXT: [&str; 2] = [WORKSPACE_GIT_CAPABILITY, WORKSPACE_GIT_TEXT_CAPABILITY];

fn fake_claude(directory: &Path, result: &Value) -> std::path::PathBuf {
    std::fs::write(directory.join("answer.jsonl"), format!("{result}\n")).unwrap();
    #[cfg(windows)]
    let (name, script) = (
        "claude.cmd",
        "@echo %* %CLAUDE_CONFIG_DIR%>\"%~dp0arguments\"\r\n\
         @powershell -NoProfile -NonInteractive -Command \"$root = '%~dp0'; [IO.File]::WriteAllText($root + 'asked', [Console]::In.ReadToEnd()); while (Test-Path ($root + 'hold')) { Start-Sleep -Milliseconds 50 }; [IO.File]::WriteAllText($root + 'finished', ''); [Console]::Out.Write([IO.File]::ReadAllText($root + 'answer.jsonl'))\"\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "claude",
        "#!/bin/sh\nroot=$(dirname \"$0\")\necho \"$* $CLAUDE_CONFIG_DIR\" > \"$root/arguments\"\ncat > \"$root/asked\"\nwhile [ -f \"$root/hold\" ]; do sleep 0.05; done\n: > \"$root/finished\"\ncat \"$root/answer.jsonl\"\n",
    );
    let path = directory.join(name);
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::provider_launch_budget::warm_first_execution(&path);
        for left in ["arguments", "asked", "finished"] {
            let _ = std::fs::remove_file(directory.join(left));
        }
    }
    path
}

fn writing_runtime(data: &Path, claude: std::path::PathBuf) -> RuntimeFacade {
    runtime(data).with_git_writers(AgentChatSideQuestionRunnerSources {
        data_dir: data.into(),
        executables: ProviderExecutables::explicit(Some(claude), None),
        claurst_models: None,
        accounts: Some(accounts(data)),
    })
}

fn write_text(root: &Path, change: &Value) -> Value {
    let mut operation = json!({
        "kind": "writeText", "text": "commitMessage", "provider": "claude", "model": "haiku"
    });
    operation
        .as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    json!({"type": "gitRequest", "body": {
        "requestId": "text-1", "directory": root, "operation": operation
    }})
}

fn answered(text: &str) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": text, "usage": {
        "input_tokens": 900, "output_tokens": 40,
        "cache_read_input_tokens": 90, "cache_creation_input_tokens": 10
    }})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_account_and_the_chosen_model_write_the_text_of_the_staged_change() {
    let data = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    let claude = fake_claude(tools.path(), &answered("Add notes\n\nThey were missing."));
    let runtime = writing_runtime(data.path(), claude);
    let account = add(
        &accounts(data.path()),
        gent_types::AgentChatProvider::Claude,
        "Work",
    );
    accounts(data.path()).make_default(gent_types::AgentChatProvider::Claude, &account);
    let mut client = connect(&runtime, &TEXT).await;
    let request = write_text(&root, &json!({}));

    let nothing = exchange(&mut client, &request).await;
    assert_eq!(nothing["body"]["code"], "nothingToDescribe", "{nothing}");
    std::fs::write(root.join("notes.txt"), "staged line\n").unwrap();
    git(&root, &["add", "notes.txt"]);
    std::fs::write(root.join("private.txt"), "not staged\n").unwrap();
    let head = git(&root, &["rev-parse", "HEAD"]);

    let reply = exchange(&mut client, &request).await;
    assert_eq!(
        reply["body"]["result"],
        json!({
            "kind": "textWritten", "title": "Add notes", "body": "They were missing.",
            "partial": false, "inputTokens": 1000, "outputTokens": 40
        }),
        "{reply}"
    );
    let arguments = std::fs::read_to_string(tools.path().join("arguments")).unwrap();
    assert!(arguments.contains("--model haiku") && arguments.contains(&account));
    assert!(arguments.contains("--tools"), "{arguments}");
    let asked = std::fs::read_to_string(tools.path().join("asked")).unwrap();
    assert!(asked.contains("staged line") && !asked.contains("not staged"));
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);

    let original = write_text(&root, &json!({"accountId": "default"}));
    assert_eq!(exchange(&mut client, &original).await["type"], "gitReply");
    let arguments = std::fs::read_to_string(tools.path().join("arguments")).unwrap();
    assert!(!arguments.contains(&account), "{arguments}");

    let status = json!({"type": "gitRequest", "body": {
        "requestId": "status-1", "directory": root, "operation": {"kind": "status"}
    }});
    assert_eq!(exchange(&mut client, &status).await["type"], "gitReply");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_text_names_the_reason_and_never_uses_another_writer() {
    let data = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    std::fs::write(root.join("notes.txt"), "staged line\n").unwrap();
    git(&root, &["add", "notes.txt"]);
    let failed = json!({"type": "result", "is_error": true, "result": "usage limit reached"});
    let runtime = writing_runtime(data.path(), fake_claude(tools.path(), &failed));
    let mut client = connect(&runtime, &TEXT).await;
    for (change, kind, code) in [
        (
            json!({"accountId": "absent"}),
            "error",
            "providerAccountNotFound",
        ),
        (
            json!({"provider": "claurst"}),
            "gitFailed",
            "textProviderUnavailable",
        ),
        (json!({"model": "--resume"}), "gitFailed", "invalidRequest"),
        (json!({"text": "pullRequest"}), "gitFailed", "noBaseBranch"),
    ] {
        let reply = exchange(&mut client, &write_text(&root, &change)).await;
        assert_eq!(
            (&reply["type"], &reply["body"]["code"]),
            (&json!(kind), &json!(code)),
            "{reply}"
        );
        assert!(!tools.path().join("asked").exists(), "{change}");
    }
    let reply = exchange(&mut client, &write_text(&root, &json!({}))).await;
    assert_eq!(reply["body"]["code"], "textFailed", "{reply}");
    let message = reply["body"]["message"].as_str().unwrap();
    assert!(message.contains("usage limit reached"), "{message}");

    for missing in [
        [WORKSPACE_GIT_CAPABILITY].as_slice(),
        &[WORKSPACE_GIT_TEXT_CAPABILITY],
    ] {
        let mut older = connect(&runtime, missing).await;
        let reply = exchange(&mut older, &write_text(&root, &json!({}))).await;
        assert_eq!(reply["body"]["code"], "invalidCommand", "{reply}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_run_ends_when_the_requester_leaves_or_sends_something_else() {
    let data = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (_directory, root) = repository();
    std::fs::write(root.join("notes.txt"), "staged line\n").unwrap();
    git(&root, &["add", "notes.txt"]);
    let runtime = writing_runtime(data.path(), fake_claude(tools.path(), &answered("Late")));
    let at = |name: &str| tools.path().join(name);
    for leaves in [true, false] {
        std::fs::write(at("hold"), "").unwrap();
        let mut client = connect(&runtime, &TEXT).await;
        let request = write_text(&root, &json!({}));
        write_json_frame(&mut client, &request).await.unwrap();
        let asked = async {
            while !at("asked").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(PATIENCE, asked).await.unwrap();
        if leaves {
            drop(client);
        } else {
            write_json_frame(&mut client, &request).await.unwrap();
            let answer = timeout(PATIENCE, read_json_frame::<_, Value>(&mut client));
            let refused = answer.await.unwrap().unwrap();
            assert_eq!(refused["body"]["code"], "invalidGitTextFrame", "{refused}");
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        std::fs::remove_file(at("hold")).unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!at("finished").exists(), "leaves: {leaves}");
        std::fs::remove_file(at("asked")).unwrap();
    }
}
