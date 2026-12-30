use std::{
    fs,
    io::{self, ErrorKind, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use gent_types::file_content::FileContent;

const MAX_KEPT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const FILE_CLOCK_LAG: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceFiles {
    root: PathBuf,
}

impl WorkspaceFiles {
    pub(crate) fn of(workspace: &str) -> Self {
        Self {
            root: resolved(Path::new(workspace)),
        }
    }

    pub(crate) fn relative(&self, file: &str) -> Option<String> {
        let file = resolved(&self.root.join(file));
        let parts = file
            .strip_prefix(&self.root)
            .ok()?
            .components()
            .map(|part| match part {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        (!parts.is_empty()).then(|| parts.join("/"))
    }

    pub(crate) fn in_repository(&self, path: &str) -> String {
        let top = self
            .root
            .ancestors()
            .find(|directory| directory.join(".git").exists());
        top.and_then(|top| self.root.strip_prefix(top).ok())
            .into_iter()
            .flat_map(Path::components)
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .chain([path.to_owned()])
            .collect::<Vec<_>>()
            .join("/")
    }

    pub(crate) fn read(&self, path: &str) -> FileContent {
        let path = self.root.join(path);
        match fs::symlink_metadata(&path) {
            Err(error) if absent(&error) => FileContent::Missing,
            Ok(found) if found.is_file() && found.len() <= MAX_KEPT_FILE_BYTES => {
                fs::read(&path).map_or(FileContent::Unknown, FileContent::Bytes)
            }
            _ => FileContent::Unknown,
        }
    }

    pub(crate) fn created_since(&self, path: &str, unix_ms: u64) -> bool {
        fs::symlink_metadata(self.root.join(path))
            .and_then(|found| found.created())
            .is_ok_and(|created| {
                created + FILE_CLOCK_LAG >= UNIX_EPOCH + Duration::from_millis(unix_ms)
            })
    }

    pub(crate) fn write(&self, path: &str, content: &FileContent) -> io::Result<()> {
        let path = self.root.join(path);
        if resolved(&path) != path {
            return Err(io::Error::other("a link leads out of the recorded path"));
        }
        match content {
            FileContent::Unknown => Err(io::Error::other("the content is not known")),
            FileContent::Missing => self.remove(&path),
            FileContent::Bytes(bytes) => replace(&path, bytes),
        }
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)?;
        for directory in path.ancestors().skip(1) {
            if directory == self.root || fs::remove_dir(directory).is_err() {
                break;
            }
        }
        Ok(())
    }
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".gent-restore-")
        .tempfile_in(parent)?;
    staged.write_all(bytes)?;
    if let Some(permissions) = fs::metadata(path)
        .map(|found| found.permissions())
        .ok()
        .or_else(created_permissions)
    {
        fs::set_permissions(staged.path(), permissions)?;
    }
    staged.persist(path)?;
    Ok(())
}

fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let real = fs::canonicalize(ancestor).ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_owned())
}

fn absent(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

#[cfg(unix)]
fn created_permissions() -> Option<fs::Permissions> {
    Some(std::os::unix::fs::PermissionsExt::from_mode(0o644))
}

#[cfg(not(unix))]
const fn created_permissions() -> Option<fs::Permissions> {
    None
}
