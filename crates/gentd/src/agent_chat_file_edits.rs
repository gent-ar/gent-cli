use std::collections::{BTreeMap, BTreeSet};

use gent_core::{
    file_patch, file_patch_counts, file_patch_header, file_patch_without_original, lacks_original,
    undo_file_patch,
};
use gent_ports::LedgerError;
use gent_store::{FileEdit, FileEditOutcome, SqliteLedger};
use gent_types::WorkspaceFileChange;
use gent_types::file_content::{FileContent, FileVersion};

use super::workspace_files::WorkspaceFiles;

const MAX_CHANGED_FILES: usize = 500;

pub(crate) struct FileEdits<'a> {
    ledger: &'a SqliteLedger,
    conversation_id: &'a str,
    files: WorkspaceFiles,
}

#[derive(Debug, Default)]
pub(crate) struct Restoration {
    pub(crate) restored: Vec<String>,
    pub(crate) unrestored: Vec<String>,
}

impl<'a> FileEdits<'a> {
    pub(crate) fn of(ledger: &'a SqliteLedger, conversation_id: &'a str, workspace: &str) -> Self {
        Self {
            ledger,
            conversation_id,
            files: WorkspaceFiles::of(workspace),
        }
    }

    pub(crate) fn position(&self) -> Result<i64, LedgerError> {
        self.ledger.file_edit_position(self.conversation_id)
    }

    pub(crate) fn seal(&self) -> Result<(), LedgerError> {
        let open = self.ledger.open_file_edits(self.conversation_id)?;
        let settled = self
            .ledger
            .latest_checkpoint_position(self.conversation_id)?;
        for (index, edit) in open.iter().enumerate() {
            let next = open[index + 1..].iter().find(|next| next.path == edit.path);
            let after = next.map_or_else(|| self.files.read(&edit.path), before);
            let version = after.version();
            if version != edit.before || version == FileVersion::Unknown {
                self.finish(edit, &after)?;
            } else if next.is_some() || edit.edit_id <= settled {
                self.ledger.forget_file_edit(edit.edit_id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn patches(
        &self,
        after: i64,
        through: i64,
    ) -> Result<BTreeMap<String, String>, LedgerError> {
        let mut patches = BTreeMap::<_, String>::new();
        for edit in self
            .ledger
            .file_edits(self.conversation_id, after, through)?
        {
            let diff = edit
                .patch
                .clone()
                .unwrap_or_else(|| patch(&edit.path, &before(&edit), &self.files.read(&edit.path)));
            if !diff.is_empty() {
                patches.entry(edit.path).or_default().push_str(&diff);
            }
        }
        Ok(patches)
    }

    pub(crate) fn conversation_patches(
        &self,
        through: i64,
    ) -> Result<BTreeMap<String, String>, LedgerError> {
        Ok(self
            .ledger
            .latest_file_edits(self.conversation_id, through)?
            .into_iter()
            .filter_map(|edit| Some((edit.path, edit.conversation_patch.or(edit.patch)?)))
            .filter(|(_, patch)| !patch.is_empty())
            .collect())
    }

    pub(crate) fn restore(&self, position: i64) -> Result<Restoration, LedgerError> {
        let edits = self
            .ledger
            .file_edits(self.conversation_id, position, i64::MAX)?;
        let mut restoration = Restoration::default();
        for path in edits.iter().map(|edit| &edit.path).collect::<BTreeSet<_>>() {
            let current = self.files.read(path);
            let original = edits
                .iter()
                .rev()
                .filter(|edit| edit.path == *path)
                .try_fold(current.clone(), undone);
            match original {
                Some(original) if original == current => {}
                Some(original) if self.replace(path, &current, &original)? => {
                    restoration.restored.push(path.clone());
                }
                _ => restoration.unrestored.push(path.clone()),
            }
        }
        Ok(restoration)
    }

    fn replace(
        &self,
        path: &str,
        current: &FileContent,
        original: &FileContent,
    ) -> Result<bool, LedgerError> {
        let edit = self
            .ledger
            .add_file_edit(self.conversation_id, path, current)?;
        if let Err(error) = self.files.write(path, original) {
            eprintln!("{path} was not restored: {error}");
            self.ledger.forget_file_edit(edit.edit_id)?;
            return Ok(false);
        }
        self.finish(&edit, original)?;
        Ok(true)
    }

    fn finish(&self, edit: &FileEdit, after: &FileContent) -> Result<(), LedgerError> {
        let before = before(edit);
        let previous = self.ledger.previous_file_edit(edit)?;
        let conversation_patch = previous.and_then(|previous| {
            let diff = previous.conversation_patch.or(previous.patch)?;
            if lacks_original(&diff) {
                return Some(file_patch_without_original(&edit.path, after.text()));
            }
            let first = if diff.is_empty() {
                before.text()?.map(str::to_owned)
            } else {
                undo_file_patch(&diff, before.text()?)?
            };
            Some(file_patch(&edit.path, first.as_deref(), after.text()?))
        });
        self.ledger.finish_file_edit(
            edit.edit_id,
            &FileEditOutcome {
                after: after.version(),
                patch: patch(&edit.path, &before, after),
                conversation_patch,
                keeps_original: *after != FileContent::Unknown
                    && (before.text().is_none() || after.text().is_none()),
            },
        )
    }
}

pub(crate) fn changed_files(patches: BTreeMap<String, String>) -> (Vec<WorkspaceFileChange>, bool) {
    let truncated = patches.len() > MAX_CHANGED_FILES;
    let files = patches
        .into_iter()
        .take(MAX_CHANGED_FILES)
        .map(|(path, diff)| {
            let (added, removed) = file_patch_counts(&diff);
            WorkspaceFileChange {
                path,
                added,
                removed,
                original_unknown: lacks_original(&diff),
            }
        })
        .collect();
    (files, truncated)
}

fn undone(content: FileContent, edit: &FileEdit) -> Option<FileContent> {
    let version = content.version();
    if version == FileVersion::Unknown {
        return None;
    }
    if edit.after.as_ref() != Some(&version) {
        return (edit.before == version).then_some(content);
    }
    let original = match before(edit) {
        FileContent::Unknown => {
            FileContent::from(undo_file_patch(edit.patch.as_ref()?, content.text()?)?)
        }
        kept => kept,
    };
    (original.version() == edit.before).then_some(original)
}

fn before(edit: &FileEdit) -> FileContent {
    match (&edit.before, &edit.original) {
        (FileVersion::Missing, _) => FileContent::Missing,
        (_, Some(bytes)) => FileContent::Bytes(bytes.clone()),
        _ => FileContent::Unknown,
    }
}

fn patch(path: &str, before: &FileContent, after: &FileContent) -> String {
    match (before.text(), after.text()) {
        (Some(before), Some(after)) => file_patch(path, before, after),
        (_, after_text) if *before == FileContent::Unknown || *after == FileContent::Unknown => {
            file_patch_without_original(path, after_text)
        }
        _ if before == after => String::new(),
        _ => format!(
            "{}Binary files a/{path} and b/{path} differ\n",
            file_patch_header(path)
        ),
    }
}

#[cfg(test)]
#[path = "agent_chat_file_edits_tests.rs"]
mod tests;
