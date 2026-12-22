use std::path::{Path, PathBuf};

use gent_types::{WorkspaceGitOperation, WorkspaceGitResult, WorkspaceGitStatus};

pub struct Fixture {
    _directory: tempfile::TempDir,
    pub root: PathBuf,
}

impl Fixture {
    pub fn empty(name: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = gent_git::native(directory.path()).join(name);
        std::fs::create_dir_all(&root).unwrap();
        run(&root, &["init", "--quiet", "--initial-branch=main"]);
        configure(&root);
        Self {
            _directory: directory,
            root,
        }
    }

    pub fn committed(name: &str) -> Self {
        let fixture = Self::empty(name);
        fixture.write("README.md", "hello\n");
        run(&fixture.root, &["add", "README.md"]);
        run(&fixture.root, &["commit", "--quiet", "-m", "initial"]);
        fixture
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    pub fn git(&self, args: &[&str]) -> String {
        run(&self.root, args)
    }

    pub fn execute(&self, operation: WorkspaceGitOperation) -> WorkspaceGitResult {
        gent_git::execute(&self.root, &operation).unwrap()
    }

    pub fn status(&self) -> WorkspaceGitStatus {
        status_at(&self.root)
    }

    pub fn file(&self, path: &str) -> Option<(char, char)> {
        self.status()
            .files
            .into_iter()
            .find(|file| file.path == path)
            .map(|file| (file.index_status, file.worktree_status))
    }
}

pub fn status_at(directory: &Path) -> WorkspaceGitStatus {
    match gent_git::execute(directory, &WorkspaceGitOperation::Status).unwrap() {
        WorkspaceGitResult::Status {
            status: Some(status),
        } => status,
        other => panic!("expected a status, got {other:?}"),
    }
}

pub fn applied_status(result: WorkspaceGitResult) -> WorkspaceGitStatus {
    match result {
        WorkspaceGitResult::Applied {
            status: Some(status),
        } => status,
        other => panic!("expected an applied mutation, got {other:?}"),
    }
}

pub fn configure(root: &Path) {
    for (key, value) in [
        ("user.name", "Gent Test"),
        ("user.email", "gent@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("protocol.file.allow", "always"),
    ] {
        run(root, &["config", key, value]);
    }
}

pub fn run(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(directory)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}
