use super::CodexTurnOptions;

impl CodexTurnOptions {
    #[must_use]
    pub fn ephemeral(mut self) -> Self {
        self.ephemeral = true;
        self
    }

    pub(crate) const fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }
}
