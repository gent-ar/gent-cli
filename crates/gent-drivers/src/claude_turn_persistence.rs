use super::ClaudeTurnOptions;

impl ClaudeTurnOptions {
    #[must_use]
    pub fn without_session_persistence(mut self) -> Self {
        self.persist_session = false;
        self
    }
}

pub(super) fn append(options: &ClaudeTurnOptions, arguments: &mut Vec<String>) {
    if !options.persist_session {
        arguments.push("--no-session-persistence".into());
    }
}
