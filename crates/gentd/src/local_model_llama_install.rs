use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_EXTRACTED_BYTES: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum RuntimeInstallError {
    #[error("llama.cpp runtime archive is unreadable: {0}")]
    Archive(String),
    #[error("llama.cpp runtime archive has an unsafe or repeated member `{0}`")]
    UnsafeMember(String),
    #[error("llama.cpp runtime archive exceeds the extracted size bound")]
    TooLarge,
    #[error("llama.cpp runtime archive does not contain {0}")]
    MissingServer(&'static str),
    #[error("could not install the llama.cpp runtime: {0}")]
    Io(String),
}

struct Extraction {
    directory: PathBuf,
    names: BTreeSet<String>,
    links: Vec<(String, String)>,
    remaining_bytes: u64,
}

pub(crate) fn install(
    archives: &[PathBuf],
    directory: &Path,
) -> Result<PathBuf, RuntimeInstallError> {
    let staging = sibling(directory, ".extract");
    remove_directory(&staging)?;
    fs::create_dir_all(&staging).map_err(io_error)?;
    let mut extraction = Extraction {
        directory: staging.clone(),
        names: BTreeSet::new(),
        links: Vec::new(),
        remaining_bytes: MAX_EXTRACTED_BYTES,
    };
    let result = archives
        .iter()
        .try_for_each(|archive| extraction.archive(archive))
        .and_then(|()| extraction.resolve_links())
        .and_then(|()| publish(&staging, directory));
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

impl Extraction {
    fn archive(&mut self, archive: &Path) -> Result<(), RuntimeInstallError> {
        let file = File::open(archive).map_err(io_error)?;
        if archive.to_string_lossy().ends_with(".zip") {
            self.zip(file)
        } else {
            self.tar_gz(file)
        }
    }

    fn zip(&mut self, file: File) -> Result<(), RuntimeInstallError> {
        let mut bundle = zip::ZipArchive::new(file).map_err(archive_error)?;
        for index in 0..bundle.len() {
            let entry = bundle.by_index(index).map_err(archive_error)?;
            if entry.is_dir() {
                continue;
            }
            if !entry.is_file() {
                return Err(RuntimeInstallError::UnsafeMember(entry.name().to_owned()));
            }
            let name = entry.name().to_owned();
            self.write(&name, entry)?;
        }
        Ok(())
    }

    fn tar_gz(&mut self, file: File) -> Result<(), RuntimeInstallError> {
        let mut bundle = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in bundle.entries().map_err(archive_error)? {
            let entry = entry.map_err(archive_error)?;
            let name = entry
                .path()
                .map_err(archive_error)?
                .to_string_lossy()
                .into_owned();
            match entry.header().entry_type() {
                tar::EntryType::Directory => {}
                tar::EntryType::Regular => self.write(&name, entry)?,
                tar::EntryType::Symlink => {
                    let target = entry
                        .link_name()
                        .map_err(archive_error)?
                        .ok_or_else(|| RuntimeInstallError::UnsafeMember(name.clone()))?
                        .to_string_lossy()
                        .into_owned();
                    self.links.push((member(&name)?, member(&target)?));
                }
                _ => return Err(RuntimeInstallError::UnsafeMember(name)),
            }
        }
        Ok(())
    }

    fn write(&mut self, name: &str, source: impl Read) -> Result<(), RuntimeInstallError> {
        let base = self.claim(name)?;
        self.store(&base, source)
    }

    fn claim(&mut self, name: &str) -> Result<String, RuntimeInstallError> {
        let base = member(name)?;
        if self.names.insert(base.clone()) {
            Ok(base)
        } else {
            Err(RuntimeInstallError::UnsafeMember(name.to_owned()))
        }
    }

    fn resolve_links(&mut self) -> Result<(), RuntimeInstallError> {
        let mut pending = std::mem::take(&mut self.links);
        while let Some((unresolved, _)) = pending.first().cloned() {
            let (ready, waiting): (Vec<_>, Vec<_>) = pending
                .into_iter()
                .partition(|(_, target)| self.names.contains(target));
            if ready.is_empty() {
                return Err(RuntimeInstallError::UnsafeMember(unresolved));
            }
            for (link, target) in ready {
                let base = self.claim(&link)?;
                let source = File::open(self.directory.join(&target)).map_err(io_error)?;
                self.store(&base, source)?;
            }
            pending = waiting;
        }
        Ok(())
    }

    fn store(&mut self, base: &str, source: impl Read) -> Result<(), RuntimeInstallError> {
        let mut output = File::create(self.directory.join(base)).map_err(io_error)?;
        let copied =
            io::copy(&mut source.take(self.remaining_bytes + 1), &mut output).map_err(io_error)?;
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(copied)
            .ok_or(RuntimeInstallError::TooLarge)?;
        executable(&self.directory.join(base))
    }
}

fn member(name: &str) -> Result<String, RuntimeInstallError> {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .filter(|base| {
            !base.is_empty()
                && base.len() <= 255
                && !matches!(*base, "." | "..")
                && !base.contains(':')
                && !base.bytes().any(|byte| byte.is_ascii_control())
        })
        .ok_or_else(|| RuntimeInstallError::UnsafeMember(name.to_owned()))?;
    Ok(base.to_owned())
}

fn publish(staging: &Path, directory: &Path) -> Result<PathBuf, RuntimeInstallError> {
    let server = crate::packaged_claurst_runtime::llama_server_name();
    if !staging.join(server).is_file() {
        return Err(RuntimeInstallError::MissingServer(server));
    }
    remove_directory(directory)?;
    fs::rename(staging, directory).map_err(io_error)?;
    Ok(directory.join(server))
}

pub(crate) fn sibling(directory: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(directory.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_directory(path: &Path) -> Result<(), RuntimeInstallError> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<(), RuntimeInstallError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(io_error)
}

#[cfg(not(unix))]
fn executable(_: &Path) -> Result<(), RuntimeInstallError> {
    Ok(())
}

fn archive_error(error: impl std::fmt::Display) -> RuntimeInstallError {
    RuntimeInstallError::Archive(error.to_string())
}

fn io_error(error: io::Error) -> RuntimeInstallError {
    RuntimeInstallError::Io(error.to_string())
}

#[cfg(test)]
#[path = "local_model_llama_install_tests.rs"]
mod tests;
