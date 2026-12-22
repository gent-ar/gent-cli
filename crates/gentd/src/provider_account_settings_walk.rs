use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Result},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use super::invalid;

const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 12;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Stamp {
    len: u64,
    modified_ns: u64,
}

pub(super) struct Walk<'a> {
    source: &'a Path,
    root: PathBuf,
    files: BTreeMap<String, Stamp>,
    bytes: u64,
    strict: bool,
}

impl<'a> Walk<'a> {
    pub(super) fn strict(source: &'a Path, names: &[&str]) -> Result<BTreeMap<String, Stamp>> {
        Self::run(source, names, true)
    }

    pub(super) fn lenient(source: &'a Path, names: &[&str]) -> BTreeMap<String, Stamp> {
        Self::run(source, names, false).unwrap_or_default()
    }

    fn run(source: &'a Path, names: &[&str], strict: bool) -> Result<BTreeMap<String, Stamp>> {
        let root = match fs::canonicalize(source) {
            Ok(root) => root,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(error),
        };
        let mut walk = Self {
            source,
            root: root.clone(),
            files: BTreeMap::new(),
            bytes: 0,
            strict,
        };
        for name in names {
            if fs::symlink_metadata(source.join(name)).is_ok() {
                walk.visit(Path::new(name), &mut vec![root.clone()])?;
            }
        }
        Ok(walk.files)
    }

    fn visit(&mut self, relative: &Path, parents: &mut Vec<PathBuf>) -> Result<()> {
        match self.enter(relative, parents) {
            Err(error) if self.strict => Err(error),
            _ => Ok(()),
        }
    }

    fn enter(&mut self, relative: &Path, parents: &mut Vec<PathBuf>) -> Result<()> {
        let resolved = fs::canonicalize(self.source.join(relative))?;
        let metadata = fs::metadata(&resolved)?;
        if metadata.is_dir() {
            if parents.contains(&resolved) {
                return Ok(());
            }
            if parents.len() > MAX_DEPTH {
                return Err(invalid("the user's settings are nested too deeply"));
            }
            let mut names = fs::read_dir(&resolved)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Result<Vec<_>>>()?;
            names.sort();
            parents.push(resolved);
            for name in names {
                if !name.to_string_lossy().starts_with('.') {
                    self.visit(&relative.join(name), parents)?;
                }
            }
            parents.pop();
            return Ok(());
        }
        let name = relative
            .to_str()
            .ok_or_else(|| invalid("a settings file name is not text"))?;
        let private = resolved.parent() == Some(&self.root) && resolved != self.root.join(relative);
        if private || !metadata.is_file() {
            return Err(invalid("a settings link does not name a settings file"));
        }
        if self.files.len() >= MAX_FILES || self.bytes + metadata.len() > MAX_BYTES {
            return Err(invalid("the user's settings are too large to share"));
        }
        self.bytes += metadata.len();
        self.files.insert(name.to_owned(), stamp(&metadata));
        Ok(())
    }
}

fn stamp(metadata: &fs::Metadata) -> Stamp {
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|time| u64::try_from(time.as_nanos()).ok())
        .unwrap_or_default();
    Stamp {
        len: metadata.len(),
        modified_ns,
    }
}
