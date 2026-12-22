use std::{
    fs::{self, File},
    io::{self, BufReader, ErrorKind, Read},
    path::{Path, PathBuf},
};

use crate::{links::link_between, workspace_changes::staging::Place};

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Entry {
    Missing,
    File,
    Link(PathBuf),
    Occupied,
}

pub(super) fn entry(root: &Path, relative: &str) -> Entry {
    let path = root.join(relative);
    if link_between(root, Path::new(relative)).is_some() {
        return Entry::Occupied;
    }
    match fs::symlink_metadata(&path) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Entry::Missing
        }
        Ok(found) if found.file_type().is_symlink() => {
            fs::read_link(&path).map_or(Entry::Occupied, Entry::Link)
        }
        Ok(found) if found.is_file() => Entry::File,
        Ok(found) if found.is_dir() && is_empty(&path) => Entry::Missing,
        _ => Entry::Occupied,
    }
}

pub(super) fn reproduced(root: &Path, relative: &str, kept: Option<&Path>) -> bool {
    match (
        entry(root, relative),
        kept.map(|kept| entry(kept, relative)),
    ) {
        (Entry::Missing, _) => true,
        (Entry::File, Some(Entry::File)) => kept.is_some_and(|kept| {
            same_bytes(&root.join(relative), &kept.join(relative)).unwrap_or(false)
        }),
        (Entry::Link(target), Some(Entry::Link(kept))) => target == kept,
        _ => false,
    }
}

pub(super) fn replace(staged: &Path, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_dir(path);
    match fs::rename(staged, path) {
        Err(error) if error.kind() == ErrorKind::CrossesDevices && staged.is_file() => {
            fs::remove_file(path).or_else(absent)?;
            fs::copy(staged, path).map(drop)
        }
        renamed => renamed,
    }
}

pub(super) fn remove(place: &Place, relative: &str) -> io::Result<()> {
    let workspace = Path::new(&place.prefix);
    fs::remove_file(place.root.join(relative)).or_else(absent)?;
    for directory in Path::new(relative)
        .ancestors()
        .skip(1)
        .take_while(|directory| *directory != workspace)
    {
        if fs::remove_dir(place.root.join(directory)).is_err() {
            break;
        }
    }
    Ok(())
}

fn absent(error: io::Error) -> io::Result<()> {
    if error.kind() == ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

fn is_empty(directory: &Path) -> bool {
    fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none())
}

fn same_bytes(disk: &Path, kept: &Path) -> io::Result<bool> {
    let stamp =
        || fs::symlink_metadata(disk).and_then(|found| Ok((found.len(), found.modified()?)));
    let seen = stamp()?;
    if seen.0 != fs::metadata(kept)?.len() {
        return Ok(false);
    }
    let (mut disk_bytes, mut kept_bytes) = (chunks(disk)?, chunks(kept)?);
    loop {
        let (mut left, mut right) = (Vec::new(), Vec::new());
        disk_bytes.by_ref().take(65_536).read_to_end(&mut left)?;
        kept_bytes.by_ref().take(65_536).read_to_end(&mut right)?;
        if left != right {
            return Ok(false);
        }
        if left.is_empty() {
            return Ok(stamp()? == seen);
        }
    }
}

fn chunks(path: &Path) -> io::Result<BufReader<File>> {
    File::open(path).map(BufReader::new)
}
