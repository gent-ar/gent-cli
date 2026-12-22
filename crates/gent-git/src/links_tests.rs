use std::path::{Path, PathBuf};

use super::{is_link, link_between};

pub(crate) fn link_directory(link: &Path, target: &Path) {
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

struct Layout {
    root: tempfile::TempDir,
    outside: tempfile::TempDir,
}

impl Layout {
    fn new() -> Self {
        let layout = Self {
            root: tempfile::tempdir().unwrap(),
            outside: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(layout.outside.path().join("b")).unwrap();
        std::fs::write(layout.outside.path().join("b").join("c.txt"), "outside").unwrap();
        std::fs::create_dir_all(layout.root.path().join("a").join("real")).unwrap();
        link_directory(
            &layout.root.path().join("a").join("link"),
            layout.outside.path(),
        );
        layout
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        let link = self.root.path().join("a").join("link");
        if is_link(&link) {
            std::fs::remove_dir(&link)
                .or_else(|_| std::fs::remove_file(&link))
                .unwrap();
        }
    }
}

#[test]
fn a_link_two_levels_above_the_file_is_named_relative_to_the_root() {
    let layout = Layout::new();
    let root = layout.root.path();
    assert_eq!(
        link_between(root, Path::new("a/link/b/c.txt")),
        Some(PathBuf::from("a").join("link"))
    );
    if cfg!(windows) {
        assert_eq!(
            link_between(root, Path::new(r"a\link\b")),
            Some(PathBuf::from("a").join("link"))
        );
    }
    assert!(is_link(&root.join("a").join("link")));
    assert!(root.join("a/link/b/c.txt").is_file());
}

#[test]
fn the_last_component_ordinary_folders_and_missing_paths_are_not_reported() {
    let layout = Layout::new();
    let root = layout.root.path();
    assert_eq!(link_between(root, Path::new("a/link")), None);
    assert_eq!(link_between(root, Path::new("a/real/new.txt")), None);
    assert_eq!(link_between(root, Path::new("a/missing/b/c.txt")), None);
    assert_eq!(link_between(root, Path::new("c.txt")), None);
    assert_eq!(link_between(root, Path::new("")), None);
    assert!(!is_link(&root.join("a").join("real")));
    assert!(!is_link(&root.join("absent")));
}

#[test]
fn a_root_reached_through_a_link_is_not_reported() {
    let layout = Layout::new();
    let through = layout.root.path().join("a").join("link");
    assert_eq!(link_between(&through, Path::new("b/c.txt")), None);
}
