use std::path::Path;

use gent_protocol::WorkspaceGitFrame;

use super::RuntimeFacade;
use crate::{
    agent_chat_intent_error::AgentChatIntentError, text_only_run::Requester, workspace_git_api,
};

#[path = "git_text.rs"]
mod git_text;
#[path = "pull_requests.rs"]
mod pull_requests;

use git_text::TextRequest;
pub(super) use pull_requests::GithubCli;

impl RuntimeFacade {
    #[cfg(test)]
    pub(crate) fn with_github(mut self, github: GithubCli) -> Self {
        self.github = github;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_git_writers(
        mut self,
        writers: crate::agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
    ) -> Self {
        self.agent_chat_side_question_runners = Some(writers);
        self
    }

    pub(super) fn exchange_workspace_git(
        &self,
        frame: WorkspaceGitFrame,
        requester: Requester,
    ) -> Result<WorkspaceGitFrame, AgentChatIntentError> {
        if let WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            operation,
        } = &frame
        {
            let path = Path::new(directory);
            let answer = match TextRequest::of(operation) {
                Some(text) => Some(text.write(
                    path,
                    self.agent_chat_side_question_runners.as_ref(),
                    requester,
                )?),
                None => pull_requests::answer(&self.github, path, operation),
            };
            if let Some(answer) = answer {
                return Ok(workspace_git_api::reply(
                    request_id.clone(),
                    directory.clone(),
                    answer.into(),
                ));
            }
        }
        workspace_git_api::exchange(&self.coordinator, &self.transcript_import_ledger, frame)
    }
}
