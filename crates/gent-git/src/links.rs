use std::path::{Component, Path, PathBuf};

#[must_use]
pub fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.file_type().is_symlink())
}

#[must_use]
pub fn link_between(root: &Path, relative: &Path) -> Option<PathBuf> {
    let parts = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut prefix = PathBuf::new();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        prefix.push(part);
        let found = std::fs::symlink_metadata(root.join(&prefix)).ok()?;
        if found.file_type().is_symlink() {
            return Some(prefix);
        }
        if !found.is_dir() {
            return None;
        }
    }
    None
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
