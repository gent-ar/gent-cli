use std::collections::BTreeSet;

use gent_core::{patch_of_file, redo_file_patch, undo_file_patch};
use gent_drivers::edited_files::{CodexFileEdit, CodexFileEdits};
use gent_ports::{AgentChatWorkspaceLedger, LedgerError};
use gent_types::file_content::FileContent;

use super::workspace_files::WorkspaceFiles;
use crate::startup::unix_millis;

pub(crate) fn keep_before_edit<L: AgentChatWorkspaceLedger>(
    ledger: &L,
    conversation_id: &str,
    run_id: &str,
    files: &[String],
) {
    if files.is_empty() {
        return;
    }
    let kept = Capture::of(ledger, conversation_id, run_id).and_then(|capture| {
        files
            .iter()
            .filter_map(|file| capture.files.relative(file))
            .try_for_each(|path| capture.keep(&path, &capture.files.read(&path)).map(|_| ()))
    });
    report(kept);
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CodexEdits {
    recent: Vec<RecentEdit>,
    overwritten: Vec<OverwrittenFile>,
    touched: BTreeSet<(String, String)>,
}

#[derive(Clone, Debug)]
struct OverwrittenFile {
    turn_id: String,
    path: String,
    content: String,
}

#[derive(Clone, Debug)]
struct RecentEdit {
    path: String,
    source: String,
    read_at_unix_ms: u64,
    content: Option<String>,
    diffs: Vec<String>,
}

impl CodexEdits {
    pub(crate) fn keep<L: AgentChatWorkspaceLedger>(
        &mut self,
        ledger: &L,
        conversation_id: &str,
        run_id: &str,
        edited: CodexFileEdits,
    ) {
        let CodexFileEdits {
            turn_id,
            started_at_unix_ms: started,
            edits,
        } = edited;
        self.recent
            .retain(|recent| started.is_none_or(|started| started <= recent.read_at_unix_ms));
        report(
            Capture::of(ledger, conversation_id, run_id).and_then(|capture| {
                edits
                    .into_iter()
                    .try_for_each(|edit| self.keep_edit(&capture, &turn_id, started, edit))
            }),
        );
    }

    fn keep_edit<L: AgentChatWorkspaceLedger>(
        &mut self,
        capture: &Capture<'_, L>,
        turn_id: &str,
        started: Option<u64>,
        edit: CodexFileEdit,
    ) -> Result<(), LedgerError> {
        let created = |path: &str| {
            if started.is_some_and(|started| capture.files.created_since(path, started)) {
                FileContent::Missing
            } else {
                FileContent::Unknown
            }
        };
        match edit {
            CodexFileEdit::Created { path, content } => {
                let Some(path) = capture.files.relative(&path) else {
                    return Ok(());
                };
                let before = created(&path);
                let kept = capture.keep(&path, &before)?;
                if self.touch(turn_id, &path) && kept && before == FileContent::Unknown {
                    self.overwritten.push(OverwrittenFile {
                        turn_id: turn_id.to_owned(),
                        path,
                        content,
                    });
                }
            }
            CodexFileEdit::TurnDiffed { diff } => {
                for file in self
                    .overwritten
                    .extract_if(.., |file| file.turn_id == turn_id)
                {
                    if let Some(original) =
                        patch_of_file(&diff, &capture.files.in_repository(&file.path))
                            .and_then(|patch| undo_file_patch(patch, Some(&file.content)))
                    {
                        capture.correct(&file.path, &FileContent::from(original))?;
                    }
                }
            }
            CodexFileEdit::Deleted { path, content } => {
                if let Some(path) = capture.files.relative(&path) {
                    self.touch(turn_id, &path);
                    self.reread(capture, &path, None, &content)?;
                    capture.keep(&path, &FileContent::Bytes(content.into_bytes()))?;
                }
            }
            CodexFileEdit::Patched {
                path,
                moved_to,
                diff,
            } => {
                let target = moved_to
                    .as_deref()
                    .and_then(|target| capture.files.relative(target));
                if let Some(target) = &target {
                    self.touch(turn_id, target);
                    capture.keep(target, &created(target))?;
                }
                let Some(path) = capture.files.relative(&path) else {
                    return Ok(());
                };
                self.touch(turn_id, &path);
                self.reread(capture, &path, Some(&diff), "")?;
                let source = if moved_to.is_some() {
                    target
                } else {
                    Some(path.clone())
                };
                let current = source
                    .as_deref()
                    .map_or(FileContent::Unknown, |source| capture.files.read(source));
                let recent = RecentEdit {
                    source: source.unwrap_or_default(),
                    path,
                    read_at_unix_ms: unix_millis(),
                    content: current.text().flatten().map(str::to_owned),
                    diffs: vec![diff],
                };
                if capture.keep(&recent.path, &recent.original())? {
                    self.recent.push(recent);
                }
            }
        }
        Ok(())
    }

    fn touch(&mut self, turn_id: &str, path: &str) -> bool {
        self.overwritten.retain(|file| file.path != path);
        self.touched.insert((turn_id.to_owned(), path.to_owned()))
    }

    fn reread<L: AgentChatWorkspaceLedger>(
        &mut self,
        capture: &Capture<'_, L>,
        path: &str,
        diff: Option<&str>,
        deleted: &str,
    ) -> Result<(), LedgerError> {
        for recent in self
            .recent
            .iter_mut()
            .filter(|recent| recent.source == path)
        {
            let original = match (diff, &recent.content) {
                (None, None) => {
                    recent.content = Some(deleted.to_owned());
                    recent.original()
                }
                (Some(diff), Some(content)) if undone(diff, content).is_some() => {
                    recent.diffs.push(diff.to_owned());
                    if redo_file_patch(diff, content).is_some() {
                        FileContent::Unknown
                    } else {
                        recent.original()
                    }
                }
                _ => continue,
            };
            capture.correct(&recent.path, &original)?;
        }
        Ok(())
    }
}

impl RecentEdit {
    fn original(&self) -> FileContent {
        self.content
            .as_deref()
            .and_then(|content| {
                self.diffs
                    .iter()
                    .rev()
                    .try_fold(content.to_owned(), |content, diff| undone(diff, &content))
            })
            .map_or(FileContent::Unknown, |original| {
                FileContent::Bytes(original.into_bytes())
            })
    }
}

fn undone(diff: &str, content: &str) -> Option<String> {
    undo_file_patch(diff, Some(content)).flatten()
}

struct Capture<'a, L> {
    ledger: &'a L,
    conversation_id: &'a str,
    files: WorkspaceFiles,
}

impl<'a, L: AgentChatWorkspaceLedger> Capture<'a, L> {
    fn of(ledger: &'a L, conversation_id: &'a str, run_id: &str) -> Result<Self, LedgerError> {
        let workspace = ledger.agent_chat_workspace_for_run(conversation_id, run_id)?;
        Ok(Self {
            ledger,
            conversation_id,
            files: WorkspaceFiles::of(&workspace.canonical_path),
        })
    }

    fn keep(&self, path: &str, before: &FileContent) -> Result<bool, LedgerError> {
        self.ledger
            .keep_file_before_edit(self.conversation_id, path, before)
    }

    fn correct(&self, path: &str, before: &FileContent) -> Result<(), LedgerError> {
        self.ledger
            .correct_file_before_edit(self.conversation_id, path, before)
    }
}

fn report(kept: Result<(), LedgerError>) {
    if let Err(error) = kept {
        eprintln!("an edited file was not kept for restore: {error}");
    }
}

#[cfg(test)]
#[path = "file_edit_capture_tests.rs"]
mod tests;
