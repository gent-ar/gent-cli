use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use super::support::{Gentd, gentd};
use gent_protocol::{
    AGENT_CHAT_ARCHIVE_CAPABILITY, AGENT_CHAT_INTENTS_CAPABILITY, Hello, WireFrame,
    conversation_links::CONVERSATION_LINKS_CAPABILITY, read_frame, read_json_frame, write_frame,
    write_json_frame,
};
use gent_types::{CapabilitySet, PROTOCOL_MAX, PROTOCOL_MIN};
use serde_json::{Value, json};

const FAKE_CLAUDE: &str = include_str!("../../testdata/fake-claude-stream-json.py");

fn python() -> PathBuf {
    let installed = std::env::var_os("LOCALAPPDATA")
        .and_then(|local| std::fs::read_dir(Path::new(&local).join("Programs/Python")).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("python.exe"));
    ["python3", "python"]
        .map(PathBuf::from)
        .into_iter()
        .chain(installed)
        .find(|python| {
            Command::new(python)
                .args(["-c", "import sys; sys.exit(sys.version_info < (3, 8))"])
                .output()
                .is_ok_and(|output| output.status.success())
        })
        .expect("the fake Claude provider needs Python 3.8 or newer")
}

pub fn fake_provider(directory: &Path, stem: &str, source: &str) -> PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    let script = directory.join(format!("{stem}.py"));
    std::fs::write(&script, source).unwrap();
    let (python, script) = (python().display().to_string(), script.display().to_string());
    #[cfg(windows)]
    let (name, launcher) = (".cmd", format!("@\"{python}\" \"{script}\" %*\r\n"));
    #[cfg(unix)]
    let (name, launcher) = (
        "",
        format!("#!/bin/sh\nexec \"{python}\" \"{script}\" \"$@\"\n"),
    );
    let path = directory.join(format!("{stem}{name}"));
    std::fs::write(&path, launcher).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
async fn connect(data_dir: &Path) -> std::io::Result<Stream> {
    Stream::connect(data_dir.join("gentd.sock")).await
}

#[cfg(windows)]
fn connect(data_dir: &Path) -> std::future::Ready<std::io::Result<Stream>> {
    std::future::ready(
        tokio::net::windows::named_pipe::ClientOptions::new()
            .open(gent_types::windows_pipe_name(data_dir)),
    )
}

pub struct Client(Stream);

impl Client {
    pub async fn open(data_dir: &Path) -> Self {
        Self::greet(connect(data_dir).await.unwrap()).await
    }

    async fn greet(mut stream: Stream) -> Self {
        write_frame(
            &mut stream,
            &WireFrame::Hello(Hello {
                protocol_min: PROTOCOL_MIN,
                protocol_max: PROTOCOL_MAX,
                capabilities: CapabilitySet(vec![
                    AGENT_CHAT_ARCHIVE_CAPABILITY.into(),
                    AGENT_CHAT_INTENTS_CAPABILITY.into(),
                    gent_protocol::AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY.into(),
                    CONVERSATION_LINKS_CAPABILITY.into(),
                ]),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut stream).await.unwrap(),
            WireFrame::Negotiated(_)
        ));
        Self(stream)
    }

    pub async fn ask(&mut self, kind: &str, body: Value) -> Value {
        write_json_frame(&mut self.0, &json!({"type": kind, "body": body}))
            .await
            .unwrap();
        let reply: Value = read_json_frame(&mut self.0).await.unwrap();
        assert_ne!(reply["type"], "error", "{kind}: {reply}");
        reply["body"].clone()
    }
}

pub struct Daemon {
    process: Gentd,
    client: Client,
}

impl Daemon {
    pub async fn start(data_dir: &Path, claude: &Path) -> Self {
        Self::launch(data_dir, claude, &[]).await
    }

    pub async fn launch(data_dir: &Path, claude: &Path, envs: &[(&str, &Path)]) -> Self {
        wait_until_unowned(data_dir);
        let mut process = Gentd(
            gentd(data_dir)
                .arg("--standalone-authority")
                .env("GENT_CLAUDE_EXECUTABLE", claude)
                .envs(envs.iter().copied())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        let stream = loop {
            if let Ok(stream) = connect(data_dir).await {
                break stream;
            }
            assert!(
                process.0.try_wait().unwrap().is_none(),
                "gentd stopped before it served"
            );
            assert!(Instant::now() < deadline, "gentd did not serve");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let client = Client::greet(stream).await;
        Self { process, client }
    }

    pub async fn ask(&mut self, kind: &str, body: Value) -> Value {
        self.client.ask(kind, body).await
    }

    pub async fn prompt(&mut self, kind: &str, conversation: &str, text: &str) -> String {
        let body = self
            .ask(
                kind,
                json!({
                    "requestId": format!("request-{text}"),
                    "receiptId": format!("receipt-{text}"),
                    "conversationId": conversation,
                    "text": text,
                    "attachmentIds": [],
                }),
            )
            .await;
        body["messageId"].as_str().expect("a message id").to_owned()
    }

    pub async fn create(&mut self, workspace: &Path, key: &str) -> Value {
        self.ask(
            "createConversation",
            json!({
                "requestId": key,
                "receiptId": key,
                "workspacePath": workspace,
                "selection": {"provider": "claude", "model": "haiku", "effort": "medium", "mode": "agent"},
            }),
        )
        .await
    }

    pub fn kill(mut self) {
        self.process.0.kill().unwrap();
        self.process.0.wait().unwrap();
    }
}

fn wait_until_unowned(data_dir: &Path) {
    if let Ok(lock) = std::fs::File::open(data_dir.join("gentd.lock")) {
        fs2::FileExt::lock_exclusive(&lock).unwrap();
    }
}

pub fn query(data_dir: &Path, sql: &str) -> Vec<String> {
    let ledger = rusqlite::Connection::open_with_flags(
        data_dir.join("gent.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    ledger
        .prepare(sql)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub async fn wait_until(what: &str, data_dir: &Path, sql: &str, expected: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let found = query(data_dir, sql);
        if found == expected {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {found:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub struct Chat {
    _directory: tempfile::TempDir,
    pub data_dir: PathBuf,
    pub cli: PathBuf,
    pub claude: PathBuf,
    pub conversation: String,
    pub run: String,
}

pub async fn chat() -> (Chat, Daemon) {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path().join("data");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cli = directory.path().join("cli");
    let claude = fake_provider(&cli, "claude", FAKE_CLAUDE);
    let mut first = Daemon::start(&data_dir, &claude).await;
    let created = first.create(&workspace, "create").await;
    let name = |field: &str| created[field].as_str().expect("an identity").to_owned();
    let chat = Chat {
        conversation: name("conversationId"),
        run: name("runId"),
        _directory: directory,
        data_dir,
        cli,
        claude,
    };
    (chat, first)
}

pub async fn wait_for(marker: &Path, appearing: bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !appearing && marker.exists() {
            let _ = std::fs::remove_file(marker);
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if marker.exists() == appearing {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} exists: {}",
            marker.display(),
            !appearing
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Gent",
            "-c",
            "user.email=gent@example.invalid",
        ])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

pub fn repository_whose_files_hang_git(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "--quiet"]);
    std::fs::write(root.join("notes.txt"), "before").unwrap();
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "-m", "base"]);
    let control = root.join(".git").display().to_string().replace('\\', "/");
    let clean = format!(
        "while test -e '{control}/wait'; do touch '{control}/waiting'; sleep 0.1; done; cat"
    );
    git(root, &["config", "filter.waits.clean", &clean]);
    std::fs::write(
        root.join(".git/info/attributes"),
        "notes.txt filter=waits\n",
    )
    .unwrap();
}
