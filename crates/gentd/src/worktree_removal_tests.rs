use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use gent_ports::{AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger};
use gent_protocol::WorkspaceGitFrame;
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatConversationWorktree,
    AgentChatEffort, AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelection, CapabilitySet, DurableTurnPhase, HostEpoch, ReceiptId, WorkspaceRecord,
};

use crate::workspace_git_api::{exchange, tests::git};
use crate::workspace_git_gate::occupancy;

const EPOCH: HostEpoch = HostEpoch(1);

struct Fixture {
    _parent: tempfile::TempDir,
    root: PathBuf,
    ledger: SqliteLedger,
}

impl Fixture {
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let root = gent_git::native(parent.path()).join("repository");
        std::fs::create_dir(&root).unwrap();
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["config", "core.autocrlf", "false"],
        ] {
            git(&root, args);
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "--quiet", "-m", "first"]);
        Self {
            _parent: parent,
            root,
            ledger: SqliteLedger::in_memory().unwrap(),
        }
    }

    fn worktree(&self, branch: &str) -> PathBuf {
        let repository = gent_git::Repository::require(&self.root).unwrap();
        let added = gent_git::add_worktree(&repository, branch, None).unwrap();
        let path = PathBuf::from(added.path);
        std::fs::write(path.join("work.txt"), format!("unsaved {branch}\n")).unwrap();
        path
    }

    fn conversation(&self, key: &str, workspace: &Path, worktree: Option<&Path>) {
        let create = AgentChatConversationCreate {
            receipt_id: ReceiptId(format!("create-{key}")),
            idempotency_key: format!("create-{key}"),
            host_epoch: EPOCH,
            conversation_id: AgentChatConversationId(key.into()),
            run_id: AgentChatRunId(format!("run-{key}")),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "haiku".into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Ask,
            },
        };
        let record = WorkspaceRecord {
            workspace_id: format!("workspace-{}", workspace.display()),
            canonical_path: workspace.display().to_string(),
        };
        match worktree {
            Some(path) => self.ledger.create_agent_chat_conversation_placed(
                &create,
                &record,
                Some(&AgentChatConversationWorktree {
                    path: path.display().to_string(),
                    branch: key.into(),
                }),
                None,
                false,
            ),
            None => self
                .ledger
                .create_agent_chat_conversation_in_workspace(&create, &record),
        }
        .unwrap();
    }

    fn prompt(&self, key: &str) -> AgentChatPromptSaved {
        self.ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("prompt-{key}")),
                receipt_id: ReceiptId(format!("prompt-{key}")),
                host_epoch: EPOCH,
                conversation_id: AgentChatConversationId(key.into()),
                disposition: AgentChatPromptDisposition::Send,
                text: format!("work in {key}"),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap()
    }

    fn settle(&self, saved: &AgentChatPromptSaved) {
        let message = &saved.message.message_id;
        let ledger = &self.ledger;
        ledger
            .release_agent_chat_prompt_after_readiness(message, &saved.run_id, EPOCH)
            .unwrap();
        ledger
            .claim_agent_chat_prompt_dispatch("daemon", EPOCH, AgentChatProvider::Claude)
            .unwrap()
            .unwrap();
        ledger
            .begin_agent_chat_prompt_launch(message, "daemon", EPOCH)
            .unwrap();
        ledger
            .confirm_agent_chat_prompt_started(message, "daemon", EPOCH)
            .unwrap();
        ledger
            .settle_agent_chat_prompt_terminal(
                message,
                "daemon",
                EPOCH,
                DurableTurnPhase::Completed,
            )
            .unwrap();
    }

    fn remove(&self, worktree: &Path, force: bool) -> Result<(), (String, String)> {
        remove(&self.root, &self.ledger, worktree, force)
    }
}

fn remove(
    root: &Path,
    ledger: &SqliteLedger,
    worktree: &Path,
    force: bool,
) -> Result<(), (String, String)> {
    let coordinator =
        Coordinator::new(SqliteLedger::in_memory().unwrap(), CapabilitySet::default());
    match exchange(
        &coordinator,
        ledger,
        WorkspaceGitFrame::GitRequest {
            request_id: "remove".into(),
            directory: root.display().to_string(),
            operation: gent_types::WorkspaceGitOperation::RemoveWorktree {
                path: worktree.display().to_string(),
                force,
            },
        },
    )
    .unwrap()
    {
        WorkspaceGitFrame::GitReply { .. } => Ok(()),
        WorkspaceGitFrame::GitFailed { code, message, .. } => {
            Err((code.as_str().to_owned(), message))
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn assert_in_use(refused: Result<(), (String, String)>, conversation: &str) {
    let (code, message) = refused.unwrap_err();
    assert_eq!(code, "worktreeInUse", "{message}");
    assert!(message.contains(conversation), "{message}");
}

#[test]
fn an_open_turn_refuses_removal_with_and_without_force_and_leaves_the_work_in_place() {
    let fixture = Fixture::new();
    let tree = fixture.worktree("busy");
    fixture.conversation("busy", &fixture.root, Some(&tree));
    let saved = fixture.prompt("busy");
    for force in [false, true] {
        assert_in_use(fixture.remove(&tree, force), "busy");
        assert_eq!(
            std::fs::read_to_string(tree.join("work.txt")).unwrap(),
            "unsaved busy\n"
        );
    }
    let spelled = PathBuf::from(tree.display().to_string().replace('\\', "/") + "/");
    assert_in_use(fixture.remove(&spelled, true), "busy");

    fixture.settle(&saved);
    let (code, _) = fixture.remove(&tree, false).unwrap_err();
    assert_eq!(code, "worktreeDirty");
    fixture.remove(&tree, true).unwrap();
    assert!(!tree.exists());
}

#[test]
fn a_conversation_running_in_a_folder_inside_the_worktree_counts_and_other_worktrees_are_free() {
    let fixture = Fixture::new();
    let tree = fixture.worktree("nested");
    let other = fixture.worktree("other");
    std::fs::create_dir(tree.join("packages")).unwrap();
    fixture.conversation("inside", &tree.join("packages"), None);
    fixture.conversation("other", &fixture.root, Some(&other));
    fixture.conversation("main", &fixture.root, None);
    fixture.prompt("inside");
    fixture.prompt("main");
    let saved = fixture.prompt("other");
    fixture.settle(&saved);

    assert_in_use(fixture.remove(&tree, true), "inside");
    assert!(tree.join("work.txt").is_file());
    fixture.remove(&other, true).unwrap();
    assert!(!other.exists());
}

#[test]
fn a_prompt_admitted_while_a_removal_starts_is_seen_by_the_removal() {
    let fixture = Fixture::new();
    let tree = fixture.worktree("race");
    fixture.conversation("race", &fixture.root, Some(&tree));
    let admission = occupancy::admit(&tree.display().to_string());
    let (done, on_done) = mpsc::channel();
    let (root, ledger, target) = (fixture.root.clone(), fixture.ledger.clone(), tree.clone());
    let remover = std::thread::spawn(move || {
        done.send(remove(&root, &ledger, &target, true)).unwrap();
    });
    assert!(on_done.recv_timeout(Duration::from_millis(200)).is_err());
    fixture.prompt("race");
    drop(admission);
    assert_in_use(
        on_done.recv_timeout(Duration::from_secs(30)).unwrap(),
        "race",
    );
    remover.join().unwrap();
    assert!(tree.join("work.txt").is_file());
}
