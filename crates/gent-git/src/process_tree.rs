use std::process::{Child, Command};

#[cfg(unix)]
pub(crate) fn own(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) const fn own(_: &mut Command) {}

pub(crate) fn stop(child: &mut Child) {
    let pid = child.id().to_string();
    #[cfg(unix)]
    let _ = gent_types::hidden_command("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .output();
    #[cfg(windows)]
    let _ = gent_types::hidden_command("taskkill")
        .args(["/PID", &pid, "/T", "/F"])
        .output();
    let _ = child.kill();
    let _ = child.wait();
}
