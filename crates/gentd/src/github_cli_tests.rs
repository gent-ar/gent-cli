use std::{path::Path, time::Duration};

use super::{GithubError, answered};

pub(crate) fn program(directory: &Path, name: &str, script: &str) {
    let path = directory.join(name);
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn a_program_that_does_not_answer_ends_with_everything_it_started() {
    let tools = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (name, script) = (
        "slow.cmd",
        "@powershell -NoProfile -NonInteractive -Command \"Set-Content '%~dp0started' x; Start-Sleep 8; Set-Content '%~dp0late' x\"\r\n",
    );
    #[cfg(unix)]
    let (name, script) = (
        "slow",
        "#!/bin/sh\nroot=$(dirname \"$0\")\n(: > \"$root/started\"; sleep 8; : > \"$root/late\") &\nwait\n",
    );
    program(tools.path(), name, script);
    let answer = answered(&tools.path().join(name), &[], "", Duration::from_secs(5));
    assert!(matches!(answer, Err(GithubError::Failed(_))));
    assert!(tools.path().join("started").exists());
    std::thread::sleep(Duration::from_secs(5));
    assert!(!tools.path().join("late").exists());
}
