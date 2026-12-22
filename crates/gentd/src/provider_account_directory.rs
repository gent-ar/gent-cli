use std::{
    fs::{self, DirBuilder},
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf},
};

use gent_types::AgentChatProvider;

const fn provider_name(provider: AgentChatProvider) -> &'static str {
    match provider {
        AgentChatProvider::Claude => "claude",
        AgentChatProvider::Codex => "codex",
        AgentChatProvider::Claurst => "claurst",
    }
}

pub(crate) fn prepare(
    root: &Path,
    provider: AgentChatProvider,
    account_id: &str,
) -> Result<PathBuf> {
    require_name(account_id)?;
    let provider_root = root.join(provider_name(provider));
    let home = provider_root.join(account_id);
    for directory in [root, &provider_root, &home] {
        create_real(directory)?;
    }
    require_inside(root, &home)?;
    Ok(home)
}

pub(crate) fn delete(root: &Path, provider: AgentChatProvider, account_id: &str) -> Result<()> {
    require_name(account_id)?;
    let provider_root = root.join(provider_name(provider));
    let home = provider_root.join(account_id);
    for directory in [root, &provider_root] {
        match fs::symlink_metadata(directory) {
            Ok(metadata) if is_real_directory(&metadata) => {}
            Ok(_) => return Err(refused()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    match fs::symlink_metadata(&home) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(metadata) if is_real_directory(&metadata) => {
            require_inside(root, &home)?;
            fs::remove_dir_all(&home)
        }
        Ok(metadata) => unlink(&home, &metadata),
    }
}

pub(crate) fn create_real(directory: &Path) -> Result<()> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) if is_real_directory(&metadata) => Ok(()),
        Ok(_) => Err(refused()),
        Err(error) if error.kind() == ErrorKind::NotFound => private_directory().create(directory),
        Err(error) => Err(error),
    }
}

pub(crate) fn contains(outer: &Path, inner: &Path) -> bool {
    let canonical = |path: &Path| {
        path.ancestors()
            .find_map(|known| {
                let resolved = fs::canonicalize(known).ok()?;
                Some(resolved.join(path.strip_prefix(known).ok()?))
            })
            .unwrap_or_else(|| path.to_path_buf())
    };
    canonical(inner).starts_with(canonical(outer))
}

#[cfg(unix)]
fn private_directory() -> DirBuilder {
    let mut builder = DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

#[cfg(not(unix))]
fn private_directory() -> DirBuilder {
    DirBuilder::new()
}

fn is_real_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && !metadata.file_type().is_symlink()
}

fn require_name(account_id: &str) -> Result<()> {
    (!account_id.is_empty()
        && account_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    .then_some(())
    .ok_or_else(refused)
}

fn require_inside(root: &Path, home: &Path) -> Result<()> {
    let expected = home.strip_prefix(root).map_err(|_| refused())?;
    (fs::canonicalize(home)? == fs::canonicalize(root)?.join(expected))
        .then_some(())
        .ok_or_else(refused)
}

fn unlink(link: &Path, metadata: &fs::Metadata) -> Result<()> {
    if cfg!(windows) && !metadata.is_file() {
        fs::remove_dir(link).or_else(|_| fs::remove_file(link))
    } else {
        fs::remove_file(link)
    }
}

fn refused() -> Error {
    Error::new(
        ErrorKind::InvalidInput,
        "the provider account directory is not a plain directory",
    )
}

#[cfg(test)]
#[path = "provider_account_directory_tests.rs"]
mod tests;
