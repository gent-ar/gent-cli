use std::path::{Path, PathBuf};

use gent_types::{WorkspaceGitFailure, WorkspaceGitOperation};

use crate::support::Fixture;

pub fn link_directory(link: &Path, target: &Path) {
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

pub fn unlink(link: &Path) {
    if gent_git::is_link(link) {
        std::fs::remove_dir(link)
            .or_else(|_| std::fs::remove_file(link))
            .unwrap();
    }
}

pub struct Outside {
    directory: tempfile::TempDir,
    links: Vec<PathBuf>,
}

impl Outside {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        for (relative, contents) in files {
            let path = directory.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        Self {
            directory,
            links: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn link_from(&mut self, link: &Path) {
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        link_directory(link, self.path());
        self.links.push(link.to_path_buf());
    }

    pub fn forget(&mut self, link: &Path) {
        unlink(link);
        self.links.retain(|held| held != link);
    }

    pub fn read(&self, relative: &str) -> Option<String> {
        std::fs::read_to_string(self.path().join(relative)).ok()
    }

    pub fn assert_untouched(&self, files: &[(&str, &str)]) {
        for (relative, contents) in files {
            assert_eq!(
                self.read(relative).as_deref(),
                Some(*contents),
                "{relative}"
            );
        }
        let count = walk(self.path());
        assert_eq!(count, files.len(), "files were added outside");
    }
}

fn walk(directory: &Path) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() { walk(&path) } else { 1 }
        })
        .sum()
}

impl Drop for Outside {
    fn drop(&mut self) {
        for link in &self.links {
            unlink(link);
        }
    }
}

pub fn refused(fixture: &Fixture, operation: WorkspaceGitOperation) -> WorkspaceGitFailure {
    gent_git::execute(&fixture.root, &operation).unwrap_err()
}

pub fn tracked(fixture: &Fixture) -> String {
    fixture.git(&["ls-files"])
}
