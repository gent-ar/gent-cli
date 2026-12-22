use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, ErrorKind, Read},
    path::Path,
};

use gent_types::WorkspaceGitFailure;

use super::nul_separated;
use crate::runner::git;
use crate::workspace_changes::{ScratchIndex, malformed, staging::Place};

#[derive(Debug)]
pub(super) struct TreeFiles {
    index: ScratchIndex,
    exact: HashMap<String, (String, String)>,
}

impl TreeFiles {
    pub(super) fn of(
        place: &Place,
        tree: &str,
        exact: Option<&str>,
    ) -> Result<Self, WorkspaceGitFailure> {
        let index = ScratchIndex::new();
        git(["read-tree", tree])
            .env("GIT_INDEX_FILE", &index.0)
            .succeed(&place.root)?;
        Ok(Self {
            index,
            exact: exact.map_or_else(|| Ok(HashMap::new()), |exact| held(place, exact))?,
        })
    }

    pub(super) fn write(&self, place: &Place, paths: &[String], into: &Path) {
        let (exact, filtered): (Vec<_>, Vec<_>) = paths
            .iter()
            .cloned()
            .partition(|path| self.exact.contains_key(path));
        self.check_out(place, &filtered, into);
        if let Err(error) = self.copy(place, &exact, into) {
            eprintln!("exact files of a checkpoint were not read: {error}");
        }
    }

    fn check_out(&self, place: &Place, paths: &[String], into: &Path) {
        if paths.is_empty() {
            return;
        }
        let written = git([
            "checkout-index".to_owned(),
            "--force".to_owned(),
            format!("--prefix={}/", into.display()),
            "-z".to_owned(),
            "--stdin".to_owned(),
        ])
        .env("GIT_INDEX_FILE", &self.index.0)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.longpaths")
        .env("GIT_CONFIG_VALUE_0", "true")
        .stdin(nul_separated(paths))
        .run(&place.root);
        if written.is_ok_and(|output| output.success) {
            return;
        }
        if let [path] = paths {
            let _ = fs::remove_file(into.join(path));
            return;
        }
        let (first, second) = paths.split_at(paths.len() / 2);
        self.check_out(place, first, into);
        self.check_out(place, second, into);
    }

    fn copy(&self, place: &Place, paths: &[String], into: &Path) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let objects: Vec<&str> = paths
            .iter()
            .flat_map(|path| [self.exact[path].1.as_str(), "\n"])
            .collect();
        let (mut child, _) = git(["cat-file", "--batch"])
            .stdin(objects.concat())
            .spawn(&place.root)
            .map_err(|failure| io::Error::other(failure.message))?;
        let mut output = BufReader::new(child.stdout.take().ok_or(ErrorKind::BrokenPipe)?);
        let copied = paths.iter().try_for_each(|path| {
            let (mode, object) = &self.exact[path];
            let file = into.join(path);
            copy_object(&mut output, object, &file)
                .and_then(|()| match mode.as_str() {
                    "100755" => mark_executable(&file),
                    _ => Ok(()),
                })
                .inspect_err(|_| {
                    let _ = fs::remove_file(&file);
                })
        });
        if copied.is_err() {
            crate::process_tree::stop(&mut child);
        }
        child.wait()?;
        copied
    }
}

fn held(
    place: &Place,
    exact: &str,
) -> Result<HashMap<String, (String, String)>, WorkspaceGitFailure> {
    let listing = git(["ls-tree", "-r", "-z", exact]).succeed(&place.root)?;
    listing
        .text()?
        .split('\0')
        .filter(|record| !record.is_empty())
        .map(|record| {
            let (entry, path) = record.split_once('\t').ok_or_else(malformed)?;
            let [mode, _, object] = entry.split(' ').collect::<Vec<_>>()[..] else {
                return Err(malformed());
            };
            Ok((path.to_owned(), (mode.to_owned(), object.to_owned())))
        })
        .collect()
}

fn copy_object(output: &mut impl BufRead, object: &str, file: &Path) -> io::Result<()> {
    let mut header = String::new();
    output.read_line(&mut header)?;
    let size: u64 = header
        .trim_end()
        .strip_prefix(object)
        .and_then(|rest| rest.strip_prefix(" blob "))
        .and_then(|size| size.parse().ok())
        .ok_or(ErrorKind::InvalidData)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let copied = io::copy(&mut output.by_ref().take(size), &mut File::create(file)?)?;
    let mut newline = [0];
    output.read_exact(&mut newline)?;
    (copied == size)
        .then_some(())
        .ok_or_else(|| ErrorKind::UnexpectedEof.into())
}

#[cfg(unix)]
fn mark_executable(file: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = fs::metadata(file)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    fs::set_permissions(file, permissions)
}

#[cfg(not(unix))]
fn mark_executable(file: &Path) -> io::Result<()> {
    fs::metadata(file).map(drop)
}
