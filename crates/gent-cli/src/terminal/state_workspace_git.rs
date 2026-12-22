use super::UiState;
use gent_types::WorkspaceGitStatus;

impl UiState {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_workspace_git(
        mut self,
        directory: &str,
        status: Option<WorkspaceGitStatus>,
    ) -> Self {
        self.set_workspace_git(directory.into(), status);
        self
    }

    pub(crate) fn set_workspace_git(
        &mut self,
        directory: String,
        status: Option<WorkspaceGitStatus>,
    ) {
        self.workspace_git.insert(directory, status);
    }

    #[must_use]
    pub(crate) fn workspace_git_due(&self, turn_ended: bool) -> Option<String> {
        self.selected_git_directory()
            .filter(|directory| turn_ended || !self.workspace_git.contains_key(*directory))
            .map(str::to_owned)
    }

    fn selected_workspace_git(&self) -> Option<&WorkspaceGitStatus> {
        self.selected_git_directory()
            .and_then(|directory| self.workspace_git.get(directory))
            .and_then(Option::as_ref)
    }

    #[must_use]
    pub(crate) fn selected_changed_file_count(&self) -> Option<u32> {
        self.selected_workspace_git()
            .map(|status| u32::try_from(status.files.len()).unwrap_or(u32::MAX))
    }

    #[must_use]
    pub(crate) fn selected_git_branch(&self) -> Option<&str> {
        self.selected_workspace_git()
            .and_then(|status| status.branch.as_deref())
    }
}

#[cfg(test)]
#[path = "state_workspace_git_tests.rs"]
pub(crate) mod tests;
