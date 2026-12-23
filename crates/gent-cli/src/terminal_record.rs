use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) struct TerminalRecord {
    path: PathBuf,
    shown: Option<String>,
}

impl TerminalRecord {
    pub(crate) fn new(data_dir: &Path) -> Self {
        let path = data_dir
            .join("terminals")
            .join(format!("{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self { path, shown: None }
    }

    pub(crate) fn show(&mut self, conversation_id: Option<&str>) {
        if self.shown.as_deref() == conversation_id {
            return;
        }
        let recorded = match conversation_id {
            Some(conversation_id) => self.write(conversation_id),
            None => std::fs::remove_file(&self.path),
        };
        if recorded.is_ok() {
            self.shown = conversation_id.map(str::to_owned);
        }
    }

    fn write(&self, conversation_id: &str) -> io::Result<()> {
        let directory = self.path.parent().ok_or(io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(directory)?;
        let record = serde_json::json!({
            "pid": std::process::id(),
            "conversationId": conversation_id,
        });
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(record.to_string().as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist(&self.path)?;
        Ok(())
    }
}

impl Drop for TerminalRecord {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::TerminalRecord;

    #[test]
    fn an_unwritable_record_never_disturbs_the_client() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("terminals");
        std::fs::write(&blocked, "file").unwrap();
        let mut record = TerminalRecord::new(directory.path());
        record.show(Some("one"));
        std::fs::remove_file(&blocked).unwrap();
        record.show(Some("one"));
        assert_eq!(std::fs::read_dir(&blocked).unwrap().count(), 1);
        drop(record);
        assert_eq!(std::fs::read_dir(&blocked).unwrap().count(), 0);
    }
}
