use std::{fs, path::Path, process::Command};

use gent_types::WorkspaceGitFailure;

use super::{Restoration, capture, discard, keep, plan_restore, stage};

fn restore(workspace: &Path, commit: &str) -> Result<Option<Vec<String>>, WorkspaceGitFailure> {
    Ok(plan_restore(workspace, commit)?.map(|plan| {
        let Restoration {
            restored,
            unrestored,
        } = plan.apply();
        assert_eq!(unrestored, Vec::<String>::new());
        restored
    }))
}

pub(super) fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Gent",
            "-c",
            "user.email=gent@example.invalid",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

pub(super) fn repository() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    git(&root, &["init", "--quiet"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join(".gitignore"), "build/\n").unwrap();
    fs::write(root.join("kept.txt"), "one\n").unwrap();
    fs::write(root.join("doomed.txt"), "delete me\n").unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("docs").join("guide.md"), "guide\n").unwrap();
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "--quiet", "-m", "base"]);
    (directory, root)
}

#[test]
fn a_staged_snapshot_holds_nothing_that_happens_before_it_is_committed() {
    let (_directory, root) = repository();
    fs::write(root.join("draft.txt"), "untracked\n").unwrap();
    fs::write(root.join("kept.txt"), "staged\n").unwrap();
    git(&root, &["add", "kept.txt"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    let expected = capture(&root).unwrap().unwrap().tree;

    let staged = stage(&root).unwrap().unwrap();
    fs::write(root.join("kept.txt"), "edited\n").unwrap();
    fs::remove_file(root.join("draft.txt")).unwrap();
    git(&root, &["mv", "doomed.txt", "renamed.txt"]);
    fs::write(root.join("created.txt"), "created\n").unwrap();
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "--quiet", "-m", "by the turn"]);
    let snapshot = staged.commit().unwrap();

    assert_eq!(snapshot.tree, expected);
    let parent = format!("{}^", snapshot.commit);
    assert_eq!(git(&root, &["rev-parse", &parent]), head);
    restore(&root, &snapshot.commit).unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(root.join("draft.txt")).unwrap(),
        "untracked\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("kept.txt")).unwrap(),
        "staged\n"
    );
    assert!(root.join("doomed.txt").exists());
    assert!(!root.join("renamed.txt").exists() && !root.join("created.txt").exists());
}

#[test]
fn restore_rewinds_shell_edits_created_files_deletions_binary_and_large_files() {
    let (_directory, root) = repository();
    fs::write(root.join("untracked-before.txt"), "the user's draft\n").unwrap();
    let image: Vec<u8> = (0..=255_u8).cycle().take(4096).collect();
    fs::write(root.join("image.bin"), &image).unwrap();
    let large: Vec<u8> = (0..(3 * 1024 * 1024))
        .map(|index: u32| u8::try_from(index % 251).unwrap())
        .collect();
    fs::write(root.join("large.dat"), &large).unwrap();
    let commit = capture(&root).unwrap().unwrap().commit;
    keep(&root, "checkpoint-a", &commit).unwrap();

    fs::write(root.join("kept.txt"), "rewritten by a shell heredoc\n").unwrap();
    fs::remove_file(root.join("doomed.txt")).unwrap();
    fs::remove_file(root.join("untracked-before.txt")).unwrap();
    fs::write(root.join("image.bin"), [1_u8, 2, 3]).unwrap();
    fs::write(root.join("large.dat"), b"truncated").unwrap();
    fs::create_dir_all(root.join("generated").join("deep")).unwrap();
    fs::write(
        root.join("generated").join("deep").join("new.rs"),
        "fn x() {}\n",
    )
    .unwrap();
    fs::write(root.join("created.txt"), "created during the turn\n").unwrap();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build").join("ignored.o"), "ignored output\n").unwrap();

    let restored = restore(&root, &commit).unwrap().unwrap();

    assert_eq!(fs::read_to_string(root.join("kept.txt")).unwrap(), "one\n");
    assert_eq!(
        fs::read_to_string(root.join("doomed.txt")).unwrap(),
        "delete me\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("untracked-before.txt")).unwrap(),
        "the user's draft\n"
    );
    assert_eq!(fs::read(root.join("image.bin")).unwrap(), image);
    assert_eq!(fs::read(root.join("large.dat")).unwrap(), large);
    assert!(!root.join("created.txt").exists());
    assert!(!root.join("generated").exists());
    assert!(root.join("build").join("ignored.o").exists());
    assert_eq!(
        restored,
        vec![
            "created.txt",
            "doomed.txt",
            "generated/deep/new.rs",
            "image.bin",
            "kept.txt",
            "large.dat",
            "untracked-before.txt",
        ]
    );
    assert!(git(&root, &["status", "--porcelain"]).contains("?? untracked-before.txt"));
}

#[test]
fn capture_and_restore_leave_the_branch_index_and_head_alone() {
    let (_directory, root) = repository();
    fs::write(root.join("kept.txt"), "staged change\n").unwrap();
    git(&root, &["add", "kept.txt"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    let branch = git(&root, &["symbolic-ref", "HEAD"]);
    let staged = git(&root, &["diff", "--cached"]);

    let commit = capture(&root).unwrap().unwrap().commit;
    keep(&root, "checkpoint-staged", &commit).unwrap();
    fs::write(root.join("kept.txt"), "agent edit\n").unwrap();
    restore(&root, &commit).unwrap().unwrap();

    assert_eq!(
        fs::read_to_string(root.join("kept.txt")).unwrap(),
        "staged change\n"
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&root, &["symbolic-ref", "HEAD"]), branch);
    assert_eq!(git(&root, &["diff", "--cached"]), staged);
    assert_eq!(
        git(
            &root,
            &["rev-parse", "refs/gent/checkpoints/checkpoint-staged^"]
        ),
        head
    );
    assert_eq!(git(&root, &["log", "--format=%H"]).lines().count(), 1);
}

#[test]
fn restore_inside_a_workspace_folder_touches_only_that_folder() {
    let (_directory, root) = repository();
    let workspace = root.join("docs");
    let commit = capture(&workspace).unwrap().unwrap().commit;
    fs::write(workspace.join("guide.md"), "edited\n").unwrap();
    fs::write(root.join("kept.txt"), "edited outside the workspace\n").unwrap();

    let restored = restore(&workspace, &commit).unwrap().unwrap();

    assert_eq!(restored, vec!["guide.md"]);
    assert_eq!(
        fs::read_to_string(workspace.join("guide.md")).unwrap(),
        "guide\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("kept.txt")).unwrap(),
        "edited outside the workspace\n"
    );
}

#[test]
fn nested_repositories_are_neither_captured_nor_restored() {
    let (_directory, root) = repository();
    let nested = root.join("vendor");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "--quiet"]);
    fs::write(nested.join("lib.txt"), "nested\n").unwrap();
    git(&nested, &["add", "--all"]);
    git(&nested, &["commit", "--quiet", "-m", "nested"]);
    let commit = capture(&root).unwrap().unwrap().commit;
    fs::write(nested.join("lib.txt"), "nested edit\n").unwrap();
    git(&nested, &["commit", "--quiet", "-am", "nested edit"]);

    let restored = restore(&root, &commit).unwrap().unwrap();

    assert_eq!(restored, Vec::<String>::new());
    assert_eq!(
        fs::read_to_string(nested.join("lib.txt")).unwrap(),
        "nested edit\n"
    );
}

#[test]
fn a_repository_without_commits_still_checkpoints() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    git(&root, &["init", "--quiet"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("first.txt"), "first\n").unwrap();
    let commit = capture(&root).unwrap().unwrap().commit;
    fs::write(root.join("first.txt"), "changed\n").unwrap();
    fs::write(root.join("second.txt"), "second\n").unwrap();

    assert_eq!(
        restore(&root, &commit).unwrap().unwrap(),
        vec!["first.txt", "second.txt"]
    );
    assert_eq!(
        fs::read_to_string(root.join("first.txt")).unwrap(),
        "first\n"
    );
    assert!(!root.join("second.txt").exists());
}

#[test]
fn a_folder_outside_git_has_no_file_checkpoint() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    assert_eq!(capture(&root).unwrap(), None);
    assert_eq!(restore(&root, &"a".repeat(40)).unwrap(), None);
}

#[test]
fn a_discarded_checkpoint_reference_is_gone() {
    let (_directory, root) = repository();
    let commit = capture(&root).unwrap().unwrap().commit;
    keep(&root, "checkpoint-old", &commit).unwrap();
    discard(&root, "checkpoint-old").unwrap();
    assert_eq!(
        git(&root, &["for-each-ref", "refs/gent/checkpoints/"]).trim(),
        ""
    );
    assert!(keep(&root, "../escape", &commit).is_err());
}

#[test]
fn restore_keeps_files_that_were_ignored_at_the_checkpoint() {
    let (_directory, root) = repository();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build").join("local.env"), "only copy\n").unwrap();
    let commit = capture(&root).unwrap().unwrap().commit;
    fs::write(root.join(".gitignore"), "").unwrap();
    fs::write(root.join("created.txt"), "created during the turn\n").unwrap();

    let restored = restore(&root, &commit).unwrap().unwrap();

    assert_eq!(restored, vec![".gitignore", "created.txt"]);
    assert_eq!(
        fs::read_to_string(root.join("build").join("local.env")).unwrap(),
        "only copy\n"
    );
}

#[test]
fn the_state_before_a_restore_holds_files_the_restore_overwrites_even_when_ignored() {
    let (_directory, root) = repository();
    fs::write(root.join("settings.env"), "then\n").unwrap();
    let commit = capture(&root).unwrap().unwrap().commit;
    fs::write(root.join(".gitignore"), "build/\nsettings.env\n").unwrap();
    fs::write(root.join("settings.env"), "only copy\n").unwrap();
    fs::write(root.join("created.txt"), "created\n").unwrap();

    let plan = plan_restore(&root, &commit).unwrap().unwrap();
    let before = plan.before.commit.clone();
    plan.apply();
    assert_eq!(
        fs::read_to_string(root.join("settings.env")).unwrap(),
        "then\n"
    );
    restore(&root, &before).unwrap().unwrap();

    assert_eq!(
        fs::read_to_string(root.join("settings.env")).unwrap(),
        "only copy\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("created.txt")).unwrap(),
        "created\n"
    );
}

#[test]
fn a_path_that_cannot_be_written_is_named_and_the_rest_is_still_restored() {
    let (_directory, root) = repository();
    let commit = capture(&root).unwrap().unwrap().commit;
    fs::write(root.join("doomed.txt"), "edited\n").unwrap();
    fs::remove_file(root.join("kept.txt")).unwrap();
    fs::create_dir(root.join("kept.txt")).unwrap();
    fs::write(root.join(".gitignore"), "build/\nkept.txt/\n").unwrap();
    fs::write(root.join("kept.txt").join("secret"), "only copy\n").unwrap();

    let restoration = plan_restore(&root, &commit).unwrap().unwrap().apply();

    assert_eq!(restoration.unrestored, ["kept.txt"]);
    assert_eq!(restoration.restored, [".gitignore", "doomed.txt"]);
    assert_eq!(
        fs::read_to_string(root.join("kept.txt").join("secret")).unwrap(),
        "only copy\n"
    );
}
