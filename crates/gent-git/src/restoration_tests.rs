use std::{fs, path::Path, path::PathBuf, process::Command};

use super::{Restoration, capture, plan_restore};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Gent",
            "-c",
            "user.email=gent@example.invalid",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct Workspace {
    _directory: tempfile::TempDir,
    root: PathBuf,
}

impl Workspace {
    fn new(files: &[(&str, &str)]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        let workspace = Self {
            _directory: directory,
            root,
        };
        for (path, text) in files {
            workspace.write(path, text);
        }
        workspace.commit();
        workspace
    }

    fn commit(&self) {
        git(&self.root, &["add", "--all"]);
        git(
            &self.root,
            &["commit", "--quiet", "--allow-empty", "-m", "base"],
        );
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.root.join(path)).ok()
    }

    fn capture(&self) -> String {
        capture(&self.root).unwrap().unwrap().commit
    }

    fn restore(&self, commit: &str) -> (String, Restoration) {
        let plan = plan_restore(&self.root, commit).unwrap().unwrap();
        let before = plan.before.commit.clone();
        (before, plan.apply())
    }

    fn round_trip(&self, commit: &str, paths: &[&str]) {
        let held: Vec<_> = paths.iter().map(|path| self.read(path)).collect();
        let (before, restoration) = self.restore(commit);
        assert_eq!(restoration.unrestored, [""; 0]);
        let (_, undone) = self.restore(&before);
        assert_eq!(undone.unrestored, [""; 0]);
        let after: Vec<_> = paths.iter().map(|path| self.read(path)).collect();
        assert_eq!(after, held);
    }
}

#[test]
fn edits_hidden_by_index_flags_are_captured_and_come_back() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let workspace = Workspace::new(&[("local.env", "committed\n"), ("a.txt", "a\n")]);
        git(&workspace.root, &["update-index", flag, "local.env"]);
        workspace.write("local.env", "then\n");
        let commit = workspace.capture();
        workspace.write("local.env", "only copy\n");
        workspace.write("a.txt", "agent\n");
        let flags = git(&workspace.root, &["ls-files", "-v"]);

        let (before, restoration) = workspace.restore(&commit);
        assert_eq!(restoration.restored, ["a.txt", "local.env"], "{flag}");
        assert_eq!(workspace.read("local.env").unwrap(), "then\n", "{flag}");
        workspace.restore(&before);

        assert_eq!(workspace.read("local.env").unwrap(), "only copy\n");
        assert_eq!(git(&workspace.root, &["ls-files", "-v"]), flags);
    }
}

#[test]
fn a_sparse_file_that_is_not_on_disk_is_neither_captured_as_deleted_nor_written() {
    let workspace = Workspace::new(&[("absent.txt", "absent\n"), ("a.txt", "a\n")]);
    git(
        &workspace.root,
        &["update-index", "--skip-worktree", "absent.txt"],
    );
    fs::remove_file(workspace.root.join("absent.txt")).unwrap();
    let commit = workspace.capture();
    assert!(git(&workspace.root, &["ls-tree", "-r", &commit]).contains("absent.txt"));
    workspace.write("a.txt", "agent\n");
    let (_, restoration) = workspace.restore(&commit);
    assert_eq!(restoration.restored, ["a.txt"]);
    assert_eq!(workspace.read("absent.txt"), None);
}

fn link_directory(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let plain = |path: &Path| {
            path.display()
                .to_string()
                .trim_start_matches(r"\\?\")
                .to_owned()
        };
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J", &plain(link), &plain(target)])
            .output()
            .unwrap();
        assert!(made.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn nothing_behind_a_directory_link_is_deleted_or_overwritten_at_any_depth() {
    for (link, path) in [
        ("linked", "linked/new.txt"),
        ("docs", "docs/one/two/guide.md"),
    ] {
        let workspace = Workspace::new(&[("docs/one/two/guide.md", "guide\n"), ("a.txt", "a\n")]);
        let commit = workspace.capture();
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join(path.split_once('/').unwrap().1);
        fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
        fs::write(&sentinel, "outside\n").unwrap();
        let _ = fs::remove_dir_all(workspace.root.join(link));
        link_directory(&workspace.root.join(link), outside.path());
        workspace.write("a.txt", "agent\n");

        let (_, restoration) = workspace.restore(&commit);

        assert_eq!(
            fs::read_to_string(&sentinel).unwrap(),
            "outside\n",
            "{path}"
        );
        assert_eq!(workspace.read("a.txt").unwrap(), "a\n");
        if cfg!(windows) {
            let expected: &[&str] = if link == "docs" { &[path] } else { &[] };
            assert_eq!(restoration.unrestored, expected);
            assert!(crate::is_link(&workspace.root.join(link)));
        }
    }
}

#[cfg(windows)]
#[test]
fn a_capture_never_holds_files_behind_a_junction_whether_tracked_or_not() {
    let workspace = Workspace::new(&[("docs/one/two/guide.md", "guide\n"), ("a.txt", "a\n")]);
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("two")).unwrap();
    for name in ["guide.md", "private.txt"] {
        fs::write(outside.path().join("two").join(name), "outside\n").unwrap();
    }
    fs::remove_dir_all(workspace.root.join("docs/one")).unwrap();
    link_directory(&workspace.root.join("docs/one"), outside.path());
    git(
        &workspace.root,
        &["update-index", "--assume-unchanged", "a.txt"],
    );
    workspace.write("a.txt", "mine\n");
    let commit = workspace.capture();
    let held = git(&workspace.root, &["ls-tree", "-r", "--name-only", &commit]);
    assert_eq!(held.trim(), "a.txt");
    assert_eq!(
        git(&workspace.root, &["show", &format!("{commit}:a.txt")]),
        "mine\n"
    );
}

fn filtered(filter: &str, clean: &str, smudge: &str) -> Workspace {
    let workspace = Workspace::new(&[]);
    git(
        &workspace.root,
        &["config", &format!("filter.{filter}.clean"), clean],
    );
    git(
        &workspace.root,
        &["config", &format!("filter.{filter}.smudge"), smudge],
    );
    workspace.write(".gitattributes", &format!("*.nb filter={filter}\n"));
    workspace.write("a.txt", "a\n");
    workspace
}

#[test]
fn a_file_its_clean_filter_strips_is_left_alone_and_named() {
    let workspace = filtered("strip", "sed -e /^output/d", "cat");
    workspace.write("book.nb", "cell one\noutput 1\n");
    workspace.commit();
    let commit = workspace.capture();
    workspace.write("book.nb", "cell two\noutput 2\n");
    workspace.write("new.nb", "cell\noutput 3\n");
    workspace.write("a.txt", "agent\n");

    let (_, restoration) = workspace.restore(&commit);

    assert_eq!(restoration.unrestored, ["book.nb", "new.nb"]);
    assert_eq!(restoration.restored, ["a.txt"]);
    assert_eq!(workspace.read("book.nb").unwrap(), "cell two\noutput 2\n");
    assert_eq!(workspace.read("new.nb").unwrap(), "cell\noutput 3\n");
}

#[test]
fn a_file_whose_filter_is_reversible_restores_and_undoes() {
    let workspace = filtered("case", "tr a-z A-Z", "tr A-Z a-z");
    workspace.write("book.nb", "one\n");
    workspace.commit();
    let commit = workspace.capture();
    workspace.write("book.nb", "two\n");
    workspace.round_trip(&commit, &["book.nb"]);
    workspace.restore(&commit);
    assert_eq!(workspace.read("book.nb").unwrap(), "one\n");
}

#[test]
fn every_line_ending_comes_back_exactly_when_a_restore_is_undone() {
    for autocrlf in ["true", "input", "false"] {
        let workspace = Workspace::new(&[("crlf.txt", "one\r\n")]);
        git(&workspace.root, &["config", "core.autocrlf", autocrlf]);
        workspace.write("lf.txt", "one\n");
        workspace.write("mixed.txt", "one\r\ntwo\n");
        let commit = workspace.capture();
        workspace.write("crlf.txt", "agent\r\n");
        workspace.write("lf.txt", "agent\n");
        workspace.write("mixed.txt", "agent\r\nmixed\n");
        workspace.write("new-lf.txt", "new\n");
        workspace.write("new-crlf.txt", "new\r\n");
        workspace.write("new-mixed.txt", "new\r\nmixed\n");
        workspace.round_trip(
            &commit,
            &[
                "crlf.txt",
                "lf.txt",
                "mixed.txt",
                "new-lf.txt",
                "new-crlf.txt",
                "new-mixed.txt",
            ],
        );
        workspace.restore(&commit);
        assert_eq!(workspace.read("new-mixed.txt"), None, "{autocrlf}");
    }
}

#[test]
fn changed_attributes_apply_before_the_files_they_govern_are_written() {
    let workspace = Workspace::new(&[(".gitattributes", "*.txt eol=crlf\n")]);
    workspace.write("a.txt", "one\r\n");
    let commit = workspace.capture();
    workspace.write(".gitattributes", "*.txt eol=lf\n");
    workspace.write("a.txt", "two\n");
    workspace.round_trip(&commit, &["a.txt", ".gitattributes"]);
    workspace.restore(&commit);
    assert_eq!(workspace.read("a.txt").unwrap(), "one\r\n");
}

#[test]
fn edits_made_between_the_snapshot_and_the_restore_are_left_alone_and_named() {
    let workspace = Workspace::new(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("gone.txt", "g\n")]);
    let commit = workspace.capture();
    workspace.write("a.txt", "agent a\n");
    workspace.write("b.txt", "agent b\n");
    workspace.write("created.txt", "agent\n");
    fs::remove_file(workspace.root.join("gone.txt")).unwrap();
    let plan = plan_restore(&workspace.root, &commit).unwrap().unwrap();
    workspace.write("a.txt", "late a \n");
    workspace.write("created.txt", "late \n");
    workspace.write("gone.txt", "late\n");

    let restoration = plan.apply();

    assert_eq!(restoration.unrestored, ["a.txt", "created.txt", "gone.txt"]);
    assert_eq!(restoration.restored, ["b.txt"]);
    assert_eq!(workspace.read("a.txt").unwrap(), "late a \n");
    assert_eq!(workspace.read("created.txt").unwrap(), "late \n");
    assert_eq!(workspace.read("gone.txt").unwrap(), "late\n");
}

#[test]
fn a_change_list_too_long_to_read_whole_refuses_before_any_file_is_touched() {
    use std::io::Write as _;
    let workspace = Workspace::new(&[("a.txt", "a\n")]);
    let blob = git(&workspace.root, &["rev-parse", "HEAD:a.txt"]);
    let mut listing = Vec::new();
    for index in 0..140_000 {
        write!(
            listing,
            "100644 blob {}\t{index:06}{}\0",
            blob.trim(),
            "n".repeat(220)
        )
        .unwrap();
    }
    let mut child = Command::new("git")
        .args(["mktree", "-z"])
        .current_dir(&workspace.root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&listing).unwrap();
    let tree = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let commit = git(&workspace.root, &["commit-tree", "-m", "wide", tree.trim()]);
    let failure = plan_restore(&workspace.root, commit.trim()).unwrap_err();
    assert!(failure.message.contains("more than"), "{}", failure.message);
    assert_eq!(workspace.read("a.txt").unwrap(), "a\n");
}

#[test]
#[ignore = "timing, run by hand"]
fn restoring_two_thousand_files_reports_its_time() {
    for autocrlf in ["false", "true"] {
        let workspace = Workspace::new(&[]);
        git(&workspace.root, &["config", "core.autocrlf", autocrlf]);
        let fill = |word: &str| {
            for index in 0..2_000 {
                let line = format!("{word} {index}\n");
                workspace.write(&format!("src/{}/{index}.txt", index % 40), &line.repeat(80));
            }
        };
        fill("then");
        let commit = workspace.capture();
        fill("now");
        let started = std::time::Instant::now();
        let plan = plan_restore(&workspace.root, &commit).unwrap().unwrap();
        let planned = started.elapsed();
        let restoration = plan.apply();
        println!(
            "autocrlf {autocrlf}: plan {planned:?}, total {:?}, restored {}, left {}",
            started.elapsed(),
            restoration.restored.len(),
            restoration.unrestored.len()
        );
    }
}

#[test]
fn files_present_outside_a_sparse_checkout_are_captured_and_absent_ones_are_kept() {
    let workspace = Workspace::new(&[
        ("in/a.txt", "a\n"),
        ("out/edited.txt", "old\n"),
        ("out/absent.txt", "kept\n"),
    ]);
    let root = &workspace.root;
    git(root, &["sparse-checkout", "set", "--cone", "in"]);
    workspace.write("out/edited.txt", "mine\n");
    workspace.write("out/new.txt", "new\n");
    let commit = workspace.capture();
    for (path, content) in [
        ("out/edited.txt", "mine\n"),
        ("out/new.txt", "new\n"),
        ("out/absent.txt", "kept\n"),
    ] {
        assert_eq!(git(root, &["show", &format!("{commit}:{path}")]), content);
    }
}

#[test]
fn restoring_a_subfolder_never_removes_the_folder_itself_or_touches_its_neighbours() {
    let workspace = Workspace::new(&[("neighbour.txt", "old\n")]);
    let folder = workspace.root.join("project");
    fs::create_dir(&folder).unwrap();
    let commit = workspace.capture();
    workspace.write("neighbour.txt", "mine\n");
    workspace.write("project/deep/made.txt", "made\n");
    let restoration = plan_restore(&folder, &commit).unwrap().unwrap().apply();
    assert_eq!(restoration.restored, ["deep/made.txt"]);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(workspace.root.join("neighbour.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_link_in_place_of_a_file_never_leads_a_restore_to_what_it_points_at() {
    let workspace = Workspace::new(&[("guide", "guide\n")]);
    let commit = workspace.capture();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("sentinel.txt"), "outside\n").unwrap();
    fs::remove_file(workspace.root.join("guide")).unwrap();
    link_directory(&workspace.root.join("guide"), outside.path());
    let (_, restoration) = workspace.restore(&commit);
    if cfg!(windows) {
        assert_eq!(restoration.unrestored, ["guide"]);
        assert!(crate::is_link(&workspace.root.join("guide")));
    } else {
        assert_eq!(restoration.restored, ["guide"]);
        assert_eq!(workspace.read("guide").as_deref(), Some("guide\n"));
    }
    assert_eq!(
        fs::read_to_string(outside.path().join("sentinel.txt")).unwrap(),
        "outside\n"
    );
}
