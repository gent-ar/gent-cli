use gent_ports::LedgerError;
use gent_types::file_content::{FileContent, FileVersion};
use rusqlite::{Connection, Row, TransactionBehavior, params};

use crate::sqlite::{SqliteLedger, queries::storage_error};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEdit {
    pub edit_id: i64,
    pub conversation_id: String,
    pub path: String,
    pub before: FileVersion,
    pub original: Option<Vec<u8>>,
    pub after: Option<FileVersion>,
    pub patch: Option<String>,
    pub conversation_patch: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEditOutcome {
    pub after: FileVersion,
    pub patch: String,
    pub conversation_patch: Option<String>,
    pub keeps_original: bool,
}

const LATEST_POSITION: &str = "(SELECT COALESCE(MAX(edit_position), -1) FROM agent_chat_file_checkpoints WHERE conversation_id = ?1)";

impl SqliteLedger {
    pub fn file_edits(
        &self,
        conversation_id: &str,
        after: i64,
        through: i64,
    ) -> Result<Vec<FileEdit>, LedgerError> {
        self.select_file_edits(
            "edit_id > ?2 AND edit_id <= ?3",
            params![conversation_id, after, through],
        )
    }

    pub fn latest_file_edits(
        &self,
        conversation_id: &str,
        through: i64,
    ) -> Result<Vec<FileEdit>, LedgerError> {
        self.select_file_edits(
            "edit_id IN (SELECT MAX(edit_id) FROM agent_chat_file_edits WHERE conversation_id = ?1 AND edit_id <= ?2 GROUP BY path)",
            params![conversation_id, through],
        )
    }

    pub fn previous_file_edit(&self, edit: &FileEdit) -> Result<Option<FileEdit>, LedgerError> {
        Ok(self
            .select_file_edits(
                "edit_id = (SELECT MAX(previous.edit_id) FROM agent_chat_file_edits previous JOIN agent_chat_file_edits edit ON edit.edit_id = ?2 WHERE previous.conversation_id = ?1 AND previous.path = edit.path AND previous.edit_id < ?2)",
                params![edit.conversation_id, edit.edit_id],
            )?
            .pop())
    }

    pub fn open_file_edits(&self, conversation_id: &str) -> Result<Vec<FileEdit>, LedgerError> {
        self.select_file_edits("after_version IS NULL", params![conversation_id])
    }

    fn select_file_edits(
        &self,
        filter: &str,
        parameters: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<FileEdit>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&format!("SELECT edit_id, conversation_id, path, before_version, before_bytes, after_version, patch, conversation_patch FROM agent_chat_file_edits WHERE conversation_id = ?1 AND {filter} ORDER BY edit_id"))
            .map_err(storage_error)?;
        statement
            .query_map(parameters, decode)
            .map_err(storage_error)?
            .collect::<Result<_, _>>()
            .map_err(storage_error)
    }

    pub fn file_edit_position(&self, conversation_id: &str) -> Result<i64, LedgerError> {
        self.read()?
            .query_row(
                "SELECT COALESCE(MAX(edit_id), 0) FROM agent_chat_file_edits WHERE conversation_id = ?1",
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub fn latest_checkpoint_position(&self, conversation_id: &str) -> Result<i64, LedgerError> {
        self.read()?
            .query_row(
                &format!("SELECT {LATEST_POSITION}"),
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub fn checkpoint_position(&self, checkpoint_id: &str) -> Result<Option<i64>, LedgerError> {
        self.read()?
            .query_row(
                "SELECT MAX(edit_position) FROM agent_chat_file_checkpoints WHERE checkpoint_id = ?1",
                [checkpoint_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub fn add_file_edit(
        &self,
        conversation_id: &str,
        path: &str,
        before: &FileContent,
    ) -> Result<FileEdit, LedgerError> {
        let edit_id = insert(&*self.lock()?, conversation_id, path, before)?;
        Ok(FileEdit {
            edit_id,
            conversation_id: conversation_id.into(),
            path: path.into(),
            before: before.version(),
            original: bytes(before).map(<[u8]>::to_vec),
            after: None,
            patch: None,
            conversation_patch: None,
        })
    }

    pub fn finish_file_edit(
        &self,
        edit_id: i64,
        outcome: &FileEditOutcome,
    ) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "UPDATE agent_chat_file_edits SET after_version = ?2, patch = ?3, conversation_patch = ?4, before_bytes = CASE WHEN ?5 THEN before_bytes END WHERE edit_id = ?1",
                params![
                    edit_id,
                    outcome.after.as_str(),
                    outcome.patch,
                    outcome.conversation_patch,
                    outcome.keeps_original
                ],
            )
            .map(drop)
            .map_err(storage_error)
    }

    pub fn forget_file_edit(&self, edit_id: i64) -> Result<(), LedgerError> {
        self.lock()?
            .execute(
                "DELETE FROM agent_chat_file_edits WHERE edit_id = ?1",
                [edit_id],
            )
            .map(drop)
            .map_err(storage_error)
    }
}

pub(in crate::sqlite) fn keep_before(
    ledger: &SqliteLedger,
    conversation_id: &str,
    path: &str,
    before: &FileContent,
) -> Result<bool, LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    if crate::sqlite::agent_chat_archive::is_removed(&transaction, conversation_id)? {
        return Ok(false);
    }
    let kept = transaction
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM agent_chat_file_edits WHERE conversation_id = ?1 AND path = ?2 AND after_version IS NULL AND edit_id > {LATEST_POSITION})"),
            [conversation_id, path],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage_error)?;
    if !kept {
        insert(&transaction, conversation_id, path, before)?;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(!kept)
}

pub(in crate::sqlite) fn correct_before(
    ledger: &SqliteLedger,
    conversation_id: &str,
    path: &str,
    before: &FileContent,
) -> Result<(), LedgerError> {
    ledger
        .lock()?
        .execute(
            "UPDATE agent_chat_file_edits SET before_version = ?3, before_bytes = ?4 WHERE edit_id = (SELECT MAX(edit_id) FROM agent_chat_file_edits WHERE conversation_id = ?1 AND path = ?2) AND after_version IS NULL",
            params![conversation_id, path, before.version().as_str(), bytes(before)],
        )
        .map(drop)
        .map_err(storage_error)
}

pub(in crate::sqlite) fn forget_evicted(
    connection: &Connection,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    connection
        .execute(
            "WITH oldest AS (SELECT MIN(edit_position) AS position FROM agent_chat_file_checkpoints WHERE conversation_id = ?1) DELETE FROM agent_chat_file_edits WHERE conversation_id = ?1 AND EXISTS (SELECT 1 FROM agent_chat_file_edits later, oldest WHERE later.conversation_id = ?1 AND later.path = agent_chat_file_edits.path AND later.edit_id > agent_chat_file_edits.edit_id AND later.edit_id <= oldest.position)",
            [conversation_id],
        )
        .map(drop)
        .map_err(storage_error)
}

pub(in crate::sqlite) fn forget_conversation(
    connection: &Connection,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    connection
        .execute(
            "DELETE FROM agent_chat_file_edits WHERE conversation_id = ?1",
            [conversation_id],
        )
        .map(drop)
        .map_err(storage_error)
}

fn insert(
    connection: &Connection,
    conversation_id: &str,
    path: &str,
    before: &FileContent,
) -> Result<i64, LedgerError> {
    connection
        .execute(
            "INSERT INTO agent_chat_file_edits (conversation_id, path, before_version, before_bytes) VALUES (?1, ?2, ?3, ?4)",
            params![conversation_id, path, before.version().as_str(), bytes(before)],
        )
        .map_err(storage_error)?;
    Ok(connection.last_insert_rowid())
}

fn bytes(content: &FileContent) -> Option<&[u8]> {
    match content {
        FileContent::Bytes(bytes) => Some(bytes),
        FileContent::Missing | FileContent::Unknown => None,
    }
}

fn decode(row: &Row<'_>) -> rusqlite::Result<FileEdit> {
    Ok(FileEdit {
        edit_id: row.get(0)?,
        conversation_id: row.get(1)?,
        path: row.get(2)?,
        before: FileVersion::from_stored(row.get(3)?),
        original: row.get(4)?,
        after: row
            .get::<_, Option<String>>(5)?
            .map(FileVersion::from_stored),
        patch: row.get(6)?,
        conversation_patch: row.get(7)?,
    })
}

#[cfg(test)]
#[path = "file_edits_tests.rs"]
mod tests;
