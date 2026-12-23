use std::{
    env::{join_paths, split_paths, var_os},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn git_command() -> Command {
    let direct = var_os("PATH")
        .filter(|_| cfg!(windows))
        .and_then(|path| behind_launcher(&path, Path::new(&home()?)));
    let Some((program, path)) = direct else {
        return gent_types::hidden_command("git");
    };
    let mut command = gent_types::hidden_command(program);
    command.env("PATH", path).env("MSYSTEM", "MINGW64");
    if var_os("PLINK_PROTOCOL").is_none() {
        command.env("PLINK_PROTOCOL", "ssh");
    }
    command
}

fn home() -> Option<OsString> {
    var_os("HOME")
        .or_else(|| {
            let mut home = var_os("HOMEDRIVE")?;
            home.push(var_os("HOMEPATH")?);
            Some(home)
        })
        .or_else(|| var_os("USERPROFILE"))
}

fn behind_launcher(path: &OsStr, home: &Path) -> Option<(PathBuf, OsString)> {
    let launcher = split_paths(path).find(|directory| directory.join("git.exe").is_file())?;
    if !launcher.file_name()?.eq_ignore_ascii_case("cmd") {
        return None;
    }
    let install = launcher.parent()?;
    let programs = install.join("mingw64").join("bin");
    let program = programs.join("git.exe");
    if !program.is_file() {
        return None;
    }
    let given = [programs, install.join("usr").join("bin"), home.join("bin")];
    let path = join_paths(given.into_iter().chain(split_paths(path))).ok()?;
    Some((program, path))
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
