use std::{path::PathBuf, sync::Arc};

use gent_ports::{ConversationSummaryRunner, PortError};
use gent_types::AgentChatProvider;

use crate::{
    claude_summary_runner::ClaudeSummaryRunner,
    claurst_side_question_runner::{ClaurstSideQuestionModels, ClaurstSideQuestionRunner},
    codex_summary_runner::CodexSummaryRunner,
    provider_executables::ProviderExecutables,
    text_only_run::TextOnlyRun,
};

const STREAM_CAPTURE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct AgentChatSideQuestionRunnerSources {
    pub(crate) data_dir: PathBuf,
    pub(crate) executables: ProviderExecutables,
    pub(crate) claurst_models: Option<Arc<dyn ClaurstSideQuestionModels>>,
    pub(crate) accounts: Option<crate::provider_accounts::ProviderAccounts>,
}

impl AgentChatSideQuestionRunnerSources {
    pub(crate) fn text_only(
        &self,
        provider: AgentChatProvider,
        run: TextOnlyRun,
    ) -> Result<Box<dyn ConversationSummaryRunner>, PortError> {
        Ok(match provider {
            AgentChatProvider::Claude => Box::new(self.claude_runner()?.text_only(run)),
            AgentChatProvider::Codex => Box::new(self.codex_runner(None)?.text_only(run)),
            AgentChatProvider::Claurst => {
                return Err(PortError::Unavailable(
                    "a local model does not write Git texts yet".into(),
                ));
            }
        })
    }

    pub(crate) fn resolve(
        &self,
        provider: AgentChatProvider,
        workspace_path: Option<&str>,
        conversation_id: &str,
    ) -> Result<Box<dyn ConversationSummaryRunner>, PortError> {
        match provider {
            AgentChatProvider::Claude => Ok(Box::new(self.claude_runner()?)),
            AgentChatProvider::Codex => Ok(Box::new(self.codex_runner(workspace_path)?)),
            AgentChatProvider::Claurst => self
                .claurst_models
                .clone()
                .map(|models| {
                    Box::new(ClaurstSideQuestionRunner::new(models, conversation_id))
                        as Box<dyn ConversationSummaryRunner>
                })
                .ok_or_else(|| PortError::Unavailable("Claurst is not attached".into())),
        }
    }

    fn claude_runner(&self) -> Result<ClaudeSummaryRunner, PortError> {
        let resolver = self
            .executables
            .locks(AgentChatProvider::Claude)
            .map_err(|error| PortError::Unavailable(error.to_string()))?;
        Ok(ClaudeSummaryRunner::new(
            Arc::new(resolver),
            self.accounts.clone(),
        ))
    }

    fn codex_runner(&self, workspace_path: Option<&str>) -> Result<CodexSummaryRunner, PortError> {
        let resolver = self
            .executables
            .locks(AgentChatProvider::Codex)
            .map_err(|error| PortError::Unavailable(error.to_string()))?;
        let workspace_root = workspace_path.map_or_else(|| self.data_dir.clone(), PathBuf::from);
        Ok(CodexSummaryRunner::new(
            crate::node_runtime_lock::standalone_provider_launcher(STREAM_CAPTURE_BYTES),
            Arc::new(resolver),
            workspace_root,
            self.accounts.clone(),
        ))
    }
}

#[cfg(test)]
#[path = "agent_chat_side_question_runners_tests.rs"]
mod tests;
