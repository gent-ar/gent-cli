use std::path::{Path, PathBuf};

use gent_protocol::{WORKSPACE_GIT_CAPABILITY, WORKSPACE_GIT_PULL_REQUEST_CAPABILITY};
use serde_json::{Value, json};
use tokio::io::DuplexStream;

use super::{GithubCli, github_cli::tests::program};
use crate::agent_chat_checkpoint_api::{
    capture::support::{git, repository},
    turn_diff::transport_tests::{connect, exchange, runtime},
};

const PULL_REQUESTS: [&str; 2] = [
    WORKSPACE_GIT_CAPABILITY,
    WORKSPACE_GIT_PULL_REQUEST_CAPABILITY,
];
const OPEN: &str = r#"[{"number":9,"url":"https://github.com/base/repo/pull/9","baseRefName":"main","headRepositoryOwner":{"login":"stranger"}},{"number":12,"url":"https://user:secret@github.com/base/repo/pull/12","baseRefName":"main","headRepositoryOwner":{"login":"Base"}}]"#;

struct Desk {
    _data: tempfile::TempDir,
    _directory: tempfile::TempDir,
    tools: tempfile::TempDir,
    root: PathBuf,
    client: DuplexStream,
}

fn fake_gh(directory: &Path) -> PathBuf {
    std::fs::write(directory.join("list"), "[]").unwrap();
    std::fs::write(directory.join("opened"), OPEN).unwrap();
    #[cfg(windows)]
    let (name, script) = (
        "gh.cmd",
        "@echo off\r\n\
         (echo %*)>>\"%~dp0calls\"\r\n\
         if not \"%GH_PROMPT_DISABLED%\"==\"1\" exit /b 9\r\n\
         if exist \"%~dp0signed-out\" exit /b 4\r\n\
         if exist \"%~dp0offline\" type \"%~dp0offline\" 1>&2& exit /b 1\r\n\
         if \"%2\"==\"list\" type \"%~dp0list\"& exit /b 0\r\n\
         findstr \"^\" >\"%~dp0body\"\r\n\
         if exist \"%~dp0fails\" type \"%~dp0fails\" 1>&2& exit /b 1\r\n\
         copy /y \"%~dp0opened\" \"%~dp0list\" >nul\r\n\
         if exist \"%~dp0lost\" exit /b 1\r\n\
         echo https://github.com/base/repo/pull/12\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "gh",
        "#!/bin/sh\nroot=$(dirname \"$0\")\nprintf '%s ' \"$@\" >> \"$root/calls\"\necho >> \"$root/calls\"\n\
         [ \"$GH_PROMPT_DISABLED\" = 1 ] || exit 9\n\
         [ -f \"$root/signed-out\" ] && exit 4\n\
         if [ -f \"$root/offline\" ]; then cat \"$root/offline\" >&2; exit 1; fi\n\
         if [ \"$2\" = list ]; then cat \"$root/list\"; exit 0; fi\n\
         cat > \"$root/body\"\n\
         if [ -f \"$root/fails\" ]; then cat \"$root/fails\" >&2; exit 1; fi\n\
         cp \"$root/opened\" \"$root/list\"\n\
         [ -f \"$root/lost\" ] && exit 1\n\
         echo https://github.com/base/repo/pull/12\n",
    );
    program(directory, name, script);
    #[cfg(windows)]
    let (name, script) = (
        "ssh.cmd",
        "@if \"%1 %2 %3\"==\"-G -- github-work\" echo hostname github.com\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "ssh",
        "#!/bin/sh\n[ \"$*\" = \"-G -- github-work\" ] && echo hostname github.com\n",
    );
    program(directory, name, script);
    directory.to_path_buf()
}

impl Desk {
    async fn open() -> Self {
        let data = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let (directory, root) = repository();
        git(&root, &["branch", "-M", "main"]);
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://me:secret@github.com/base/repo.git",
            ],
        );
        git(&root, &["update-ref", "refs/remotes/origin/main", "main"]);
        git(&root, &["switch", "--quiet", "-c", "feature-x"]);
        std::fs::write(root.join("feature.txt"), "feature\n").unwrap();
        git(&root, &["add", "feature.txt"]);
        git(&root, &["commit", "--quiet", "-m", "feature"]);
        let runtime = runtime(data.path()).with_github(GithubCli::At(fake_gh(tools.path())));
        let client = connect(&runtime, &PULL_REQUESTS).await;
        Self {
            _data: data,
            _directory: directory,
            tools,
            root,
            client,
        }
    }

    fn push(&self) {
        git(
            &self.root,
            &["update-ref", "refs/remotes/origin/feature-x", "HEAD"],
        );
    }

    fn set(&self, name: &str, text: &str) {
        std::fs::write(self.tools.path().join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.tools.path().join(name)).unwrap_or_default()
    }

    fn creations(&self) -> usize {
        self.read("calls").matches("pr create").count()
    }

    async fn ask(&mut self, operation: Value) -> Value {
        let request = json!({"type": "gitRequest", "body": {
            "requestId": "pr-1", "directory": self.root, "operation": operation
        }});
        exchange(&mut self.client, &request).await["body"].clone()
    }

    async fn state(&mut self) -> Value {
        self.ask(json!({"kind": "pullRequestState", "base": null}))
            .await["result"]
            .clone()
    }

    async fn create(&mut self, changes: Value) -> Value {
        let mut operation = json!({
            "kind": "createPullRequest", "base": "main", "title": "Add feature", "body": "Why\n",
            "expectedHead": git(&self.root, &["rev-parse", "HEAD"]).trim()
        });
        operation
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        self.ask(operation).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_state_names_the_branch_what_is_not_pushed_and_an_open_request() {
    let mut desk = Desk::open().await;
    let head = git(&desk.root, &["rev-parse", "HEAD"]).trim().to_owned();
    let mut expected = json!({
        "kind": "pullRequestState", "base": "main", "head": "feature-x", "headCommit": head,
        "unpushed": 1, "creator": "ready", "existing": null,
        "webUrl": "https://github.com/base/repo/compare/main...feature-x?expand=1"
    });
    assert_eq!(desk.state().await, expected);
    desk.push();
    desk.set("list", OPEN);
    expected["unpushed"] = json!(0);
    expected["existing"] = json!({"number": 12, "url": "https://github.com/base/repo/pull/12"});
    assert_eq!(desk.state().await, expected);
    assert!(desk.read("calls").contains("--head=feature-x"));
    git(
        &desk.root,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github-work:base/repo.git",
        ],
    );
    assert_eq!(desk.state().await, expected);
    desk.set("offline", "https://me:secret@github.com is unreachable\n");
    expected["creator"] = json!("failed");
    expected["creatorMessage"] = json!("https://github.com is unreachable");
    expected["existing"] = Value::Null;
    assert_eq!(desk.state().await, expected);
    std::fs::remove_file(desk.tools.path().join("offline")).unwrap();
    desk.set("signed-out", "");
    assert_eq!(desk.state().await["creator"], "signedOut");
    let gh = if cfg!(windows) { "gh.cmd" } else { "gh" };
    std::fs::remove_file(desk.tools.path().join(gh)).unwrap();
    assert_eq!(desk.state().await["creator"], "missing");
    git(
        &desk.root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://me:secret@gitlab.com/base/repo.git",
        ],
    );
    let state = desk.state().await;
    assert_eq!(state["creator"], "otherHost");
    let web = state["webUrl"].as_str().unwrap();
    assert!(web.starts_with("https://gitlab.com/base/repo/-/"), "{web}");
    assert!(!state.to_string().contains("secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_creation_returns_the_first_request_and_makes_no_second() {
    let mut desk = Desk::open().await;
    let refs = |root: &Path| git(root, &["for-each-ref"]);
    assert_eq!(desk.create(json!({})).await["code"], "branchNotPushed");
    desk.push();
    let before = refs(&desk.root);
    assert_eq!(
        desk.create(json!({"expectedHead": "0".repeat(40)})).await["code"],
        "headChanged"
    );
    assert_eq!(desk.creations(), 0);
    let created = json!({
        "kind": "pullRequestCreated", "number": 12, "url": "https://github.com/base/repo/pull/12"
    });
    assert_eq!(desk.create(json!({"draft": true})).await["result"], created);
    let calls = desk.read("calls");
    for argument in [
        "--repo=github.com/base/repo",
        "--head=feature-x",
        "--base=main",
        "--draft",
    ] {
        assert!(calls.contains(argument), "{calls}");
    }
    assert_eq!(desk.read("body").trim(), "Why");
    assert_eq!(desk.create(json!({})).await["result"], created);
    assert_eq!(desk.creations(), 1);
    desk.set("list", &OPEN.replace("\"main\"", "\"next\""));
    let refused = desk.create(json!({})).await;
    assert_eq!(refused["code"], "pullRequestExists", "{refused}");
    assert_eq!(desk.creations(), 1);
    assert_eq!(refs(&desk.root), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_creation_whose_answer_was_lost_is_found_and_a_failure_shows_its_reason() {
    let mut desk = Desk::open().await;
    desk.push();
    desk.set(
        "fails",
        "failed: https://me:secret@github.com/base/repo said no",
    );
    let failed = desk.create(json!({})).await;
    assert_eq!(failed["code"], "gitFailed", "{failed}");
    assert_eq!(
        failed["message"],
        "failed: https://github.com/base/repo said no"
    );
    std::fs::remove_file(desk.tools.path().join("fails")).unwrap();
    desk.set("lost", "");
    let created = desk.create(json!({})).await;
    assert_eq!(created["result"]["number"], 12, "{created}");
    desk.set("list", "[]");
    desk.set("signed-out", "");
    assert_eq!(desk.create(json!({})).await["code"], "creatorUnavailable");
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_titles_and_descriptions_stay_data() {
    let mut desk = Desk::open().await;
    desk.push();
    for title in ["", "  ", "two\nlines", "bell\u{7}", &"x".repeat(257)] {
        let refused = desk.create(json!({"title": title})).await;
        assert_eq!(refused["code"], "invalidRequest", "{title:?}");
    }
    assert_eq!(desk.creations(), 0);
    let marker = desk.tools.path().join("marker");
    let title = format!("--web \" & echo x>{} & $(touch x) `y` 'z", marker.display());
    let body = "--body-file=/etc/passwd\n\"; echo x\n";
    let created = desk.create(json!({"title": title, "body": body})).await;
    assert_eq!(created["result"]["number"], 12, "{created}");
    assert!(!marker.exists());
    assert!(desk.read("calls").contains("--title=--web"));
    assert_eq!(desk.read("body").replace('\r', ""), body);
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_requests_need_workspace_git_and_their_own_capability() {
    let desk = Desk::open().await;
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    for missing in [
        WORKSPACE_GIT_CAPABILITY,
        WORKSPACE_GIT_PULL_REQUEST_CAPABILITY,
    ] {
        let mut older = connect(&runtime, &[missing]).await;
        for operation in [
            json!({"kind": "pullRequestState"}),
            json!({"kind": "createPullRequest", "base": "main", "expectedHead": "x", "title": "t", "body": ""}),
        ] {
            let request = json!({"type": "gitRequest", "body": {
                "requestId": "pr-1", "directory": desk.root, "operation": operation
            }});
            let reply = exchange(&mut older, &request).await;
            assert_eq!(reply["body"]["code"], "invalidCommand", "{reply}");
        }
    }
}
