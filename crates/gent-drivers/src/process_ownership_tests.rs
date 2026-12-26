use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gent_types::SandboxWorkspaceAccess;

use super::{Ownership, SystemLauncher, SystemProcess, groups::ProcessGroups};
use crate::{
    ProviderHome,
    interrupt::{ProcessTreeControl, ProcessTreeSignal},
    supervisor::{LaunchIntent, ProcessLauncher, ProviderLaunch, ProviderProcess},
};

#[cfg(windows)]
const PROGRAM: (&str, &str) = (
    "login.cmd",
    "@echo off\r\n\
     if \"%1\"==\"browser\" goto browser\r\n\
     start \"\" /b cmd /c \"%~f0\" browser >nul 2>nul\r\n\
     :login\r\n\
     echo x>>\"%~dp0login\"\r\n\
     ping -n 2 127.0.0.1 >nul\r\n\
     if exist \"%~dp0login\" goto login\r\n\
     exit /b 0\r\n\
     :browser\r\n\
     echo x>>\"%~dp0browser\"\r\n\
     ping -n 2 127.0.0.1 >nul\r\n\
     if not exist \"%~dp0close\" goto browser\r\n\
     echo x>\"%~dp0closed\"\r\n",
);
#[cfg(unix)]
const PROGRAM: (&str, &str) = (
    "login",
    "#!/bin/sh\n\
     here=$(dirname \"$0\")\n\
     (while [ ! -f \"$here/close\" ]; do echo x >> \"$here/browser\"; sleep 0.2; done; echo x > \"$here/closed\") > /dev/null 2>&1 &\n\
     while true; do echo x >> \"$here/login\"; sleep 0.2; done\n",
);

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(PROGRAM.0);
        std::fs::write(&path, PROGRAM.1).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self(directory)
    }

    fn launch(&self) -> SystemProcess {
        launch(
            self.0.path(),
            &SystemLauncher::new(1024).owning_only_the_program(),
        )
    }

    fn beats(&self, name: &str) -> u64 {
        std::fs::metadata(self.0.path().join(name)).map_or(0, |file| file.len())
    }

    fn lives(&self, name: &str) -> bool {
        let before = self.beats(name);
        within(Duration::from_secs(8), || self.beats(name) > before)
    }

    fn started(&self) {
        assert!(self.lives("browser") && self.lives("login"));
    }

    fn only_the_browser_lives(&self) {
        std::thread::sleep(Duration::from_millis(1500));
        assert!(self.lives("browser"), "the browser was closed");
        assert!(!self.lives("login"), "the login program still runs");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::write(self.0.path().join("close"), "");
        within(Duration::from_secs(10), || self.beats("closed") > 0);
    }
}

fn within(limit: Duration, mut reached: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !reached() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn launch(directory: &Path, launcher: &SystemLauncher) -> SystemProcess {
    let executable: PathBuf = directory.join(PROGRAM.0);
    let lock = crate::lock::capture("claude", &executable, "1", "test").unwrap();
    launcher
        .launch(&ProviderLaunch {
            permission_binding: None,
            run_id: None,
            provider: "claude".into(),
            executable: PathBuf::from(&lock.canonical_path),
            lock,
            arguments: Vec::new(),
            intent: LaunchIntent::Start,
            workspace_root: None,
            workspace_access: SandboxWorkspaceAccess::ReadOnly,
            home: ProviderHome::Default,
        })
        .unwrap()
}

#[test]
fn ending_a_program_leaves_the_browser_it_opened_running() {
    let fixture = Fixture::new();
    let process = fixture.launch();
    fixture.started();
    process.signal_tree(ProcessTreeSignal::Kill).unwrap();
    assert!(within(Duration::from_secs(5), || {
        matches!(process.try_exit_code(), Ok(Some(_)))
    }));
    drop(process);
    fixture.only_the_browser_lives();
}

#[test]
fn ending_a_provider_ends_everything_it_started() {
    let fixture = Fixture::new();
    let process = launch(fixture.0.path(), &SystemLauncher::new(1024));
    fixture.started();
    process.signal_tree(ProcessTreeSignal::Kill).unwrap();
    assert!(within(Duration::from_secs(5), || {
        matches!(process.try_exit_code(), Ok(Some(_)))
    }));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!fixture.lives("browser") && !fixture.lives("login"));
    std::fs::write(fixture.0.path().join("closed"), "x").unwrap();
}

#[test]
fn a_program_left_by_a_stopped_owner_is_ended_without_its_browser() {
    let fixture = Fixture::new();
    let process = fixture.launch();
    fixture.started();
    let groups = ProcessGroups::open(&fixture.0.path().join("groups")).unwrap();
    let image = if cfg!(windows) { "cmd.exe" } else { "login" };
    groups
        .record(process.pid, Path::new(image), Ownership::Program)
        .unwrap();
    assert_eq!(groups.stop_recorded().unwrap(), [process.pid]);
    fixture.only_the_browser_lives();
}

#[cfg(windows)]
#[test]
fn a_hard_killed_owner_takes_the_program_but_not_the_browser() {
    const DIRECTORY: &str = "GENT_PROGRAM_OWNER_DIRECTORY";
    if let Some(directory) = std::env::var_os(DIRECTORY) {
        let _process = launch(
            Path::new(&directory),
            &SystemLauncher::new(1024).owning_only_the_program(),
        );
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let fixture = Fixture::new();
    let mut owner = gent_types::hidden_command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "process::ownership_tests::a_hard_killed_owner_takes_the_program_but_not_the_browser",
        ])
        .env(DIRECTORY, fixture.0.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    fixture.started();
    owner.kill().unwrap();
    owner.wait().unwrap();
    fixture.only_the_browser_lives();
}
