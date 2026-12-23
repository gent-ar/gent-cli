use std::{
    env::{join_paths, split_paths},
    path::Path,
};

use super::behind_launcher;

fn install(root: &Path, programs: &[&str]) {
    for directory in programs {
        std::fs::create_dir_all(root.join(directory)).unwrap();
        std::fs::write(root.join(directory).join("git.exe"), "").unwrap();
    }
}

#[test]
fn the_git_behind_the_windows_launcher_is_started_with_the_path_the_launcher_gives_it() {
    let root = tempfile::tempdir().unwrap();
    install(root.path(), &["cmd", "mingw64/bin"]);
    let home = root.path().join("home");
    let other = root.path().join("other");
    let path = join_paths([&other, &root.path().join("cmd")]).unwrap();
    let (program, given) = behind_launcher(&path, &home).unwrap();
    let programs = root.path().join("mingw64").join("bin");
    assert_eq!(program, programs.join("git.exe"));
    assert_eq!(
        split_paths(&given).collect::<Vec<_>>(),
        [
            programs,
            root.path().join("usr").join("bin"),
            home.join("bin"),
            other,
            root.path().join("cmd")
        ]
    );
}

#[test]
fn any_other_git_on_the_path_is_started_by_name() {
    let root = tempfile::tempdir().unwrap();
    install(root.path(), &["shims", "cmd", "mingw64/bin"]);
    let path = join_paths([root.path().join("shims"), root.path().join("cmd")]).unwrap();
    assert!(behind_launcher(&path, root.path()).is_none());
    let bare = tempfile::tempdir().unwrap();
    install(bare.path(), &["cmd"]);
    let path = join_paths([bare.path().join("cmd")]).unwrap();
    assert!(behind_launcher(&path, bare.path()).is_none());
}

#[cfg(windows)]
#[test]
fn hooks_and_filters_see_the_same_environment_as_through_the_launcher() {
    let environment = |mut command: std::process::Command| {
        let output = command
            .args(["-c", "alias.environment=!env", "environment"])
            .current_dir(std::env::temp_dir())
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
        lines.sort();
        lines
    };
    assert_eq!(
        environment(super::git_command()),
        environment(gent_types::hidden_command("git"))
    );
}
