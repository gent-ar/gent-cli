use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use crate::conversation_summary_log::SummarySubject;
use crate::provider_accounts::{ProviderAccounts, account_home};
use crate::text_only_run::{TEXT_RUNTIME, TextOnlyRun};
use gent_drivers::public_protocol::PublicWireFact;
use gent_drivers::{
    buffering::BufferPolicy,
    codex_runner::{CodexAppServerRunner, CodexRunStart, CodexRunnerEffect},
    codex_session::{CodexSessionConfig, CodexTurnOptions},
    process::SystemLauncher,
    supervisor::ProcessLauncher,
};
use gent_ports::{ConversationSummaryRunner, PortError, PublicProviderResolver, SummaryText};
use gent_types::{
    AgentChatProvider, NormalizedLifecycleSignal, NormalizedProviderEvent, SandboxWorkspaceAccess,
};

const BUFFERED_FRAMES: usize = 16;
const MAX_POLL_TIME: Duration =
    crate::provider_launch_budget::launch_budget(Duration::from_secs(60));
const POLL_DELAY: Duration = Duration::from_millis(5);

#[derive(Clone)]
pub(crate) struct CodexSummaryRunner<L = SystemLauncher> {
    launcher: L,
    resolver: Arc<dyn PublicProviderResolver>,
    workspace_root: PathBuf,
    accounts: Option<ProviderAccounts>,
    text_only: Option<TextOnlyRun>,
    subject: Option<SummarySubject>,
}

impl<L> std::fmt::Debug for CodexSummaryRunner<L> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CodexSummaryRunner")
            .field("workspace_root", &self.workspace_root)
            .finish_non_exhaustive()
    }
}

impl<L> CodexSummaryRunner<L> {
    pub(crate) fn new(
        launcher: L,
        resolver: Arc<dyn PublicProviderResolver>,
        workspace_root: PathBuf,
        accounts: Option<ProviderAccounts>,
    ) -> Self {
        Self {
            launcher,
            resolver,
            workspace_root,
            accounts,
            text_only: None,
            subject: None,
        }
    }

    pub(crate) fn about(self, subject: SummarySubject) -> Self {
        Self {
            subject: Some(subject),
            ..self
        }
    }

    pub(crate) fn text_only(self, run: TextOnlyRun) -> Self {
        Self {
            workspace_root: run.directory().to_path_buf(),
            text_only: Some(run),
            ..self
        }
    }
}

impl<L> ConversationSummaryRunner for CodexSummaryRunner<L>
where
    L: ProcessLauncher + Clone + Send + Sync,
{
    fn run_summary(
        &self,
        provider: &str,
        account_id: Option<&str>,
        model_version: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError> {
        if provider != "codex" {
            return Err(PortError::Unavailable(
                "Codex summary runner received another provider".into(),
            ));
        }
        if !self.workspace_root.is_absolute() {
            return Err(PortError::Unavailable(
                "Codex summary workspace is not absolute".into(),
            ));
        }
        let options = match self.text_only {
            Some(_) => CodexTurnOptions::text(model_version),
            None => CodexTurnOptions::summary(model_version),
        }
        .map_err(|error| PortError::Provider(error.to_string()))?;
        let session = CodexSessionConfig {
            working_directory: Some(self.workspace_root.to_string_lossy().into_owned()),
            resume_thread_id: None,
            turn_options: options,
            mcp_servers: None,
        };
        let home = account_home(
            self.accounts.as_ref(),
            AgentChatProvider::Codex,
            account_id,
            Some(&self.workspace_root),
        )?;
        let run_id = format!("summary-{}", uuid::Uuid::new_v4());
        let mut runner = CodexAppServerRunner::new(
            self.launcher.clone(),
            BufferPolicy::new(
                BUFFERED_FRAMES,
                gent_drivers::MAX_PROVIDER_FRAME_BYTES,
                0,
                0,
            )
            .map_err(|error| PortError::Provider(error.to_string()))?,
        );
        runner
            .start(CodexRunStart {
                home,
                run_id: run_id.clone(),
                lock: self
                    .resolver
                    .resolve("codex")
                    .map_err(|error| PortError::Unavailable(error.to_string()))?,
                session,
                workspace_root: self.workspace_root.clone(),
                workspace_access: SandboxWorkspaceAccess::ReadOnly,
                prompt: prompt.into(),
                attachments: Vec::new(),
                interrupted_reply: None,
            })
            .map_err(|error| PortError::Provider(error.to_string()))?;
        let result = collect(
            &mut runner,
            &run_id,
            self.text_only.as_ref(),
            self.subject.as_ref(),
        );
        let _ = runner.terminate(&run_id);
        result
    }
}

fn collect<L, P>(
    runner: &mut CodexAppServerRunner<L, P>,
    run_id: &str,
    text_only: Option<&TextOnlyRun>,
    subject: Option<&SummarySubject>,
) -> Result<SummaryText, PortError>
where
    L: ProcessLauncher<Process = P>,
    P: gent_drivers::supervisor::ProviderProcess,
{
    let deadline = Instant::now() + text_only.map_or(MAX_POLL_TIME, |_| TEXT_RUNTIME);
    let mut output = String::new();
    let mut usage = None;
    let mut failure = None;
    loop {
        if Instant::now() >= deadline {
            return Err(PortError::Provider(
                "Codex did not finish its answer in time".into(),
            ));
        }
        text_only.map_or(Ok(()), TextOnlyRun::require_requester)?;
        subject.map_or(Ok(()), SummarySubject::require_listed)?;
        if let Some(effects) = runner
            .poll(run_id)
            .map_err(|error| PortError::Provider(error.to_string()))?
        {
            for effect in effects {
                if text_only.is_some() && uses_a_tool(&effect) {
                    return Err(PortError::Provider(
                        "Codex tried to use a tool instead of writing the text".into(),
                    ));
                }
                match effect {
                    CodexRunnerEffect::Fact(PublicWireFact::Event(
                        NormalizedProviderEvent::Output {
                            text,
                            is_partial: false,
                        },
                    )) => output = text,
                    CodexRunnerEffect::Fact(PublicWireFact::Event(
                        NormalizedProviderEvent::TurnEnded { .. },
                    )) => {
                        if let Some(message) = failure {
                            return Err(PortError::Provider(message));
                        }
                        if output.trim().is_empty() {
                            return Err(PortError::Provider("Codex returned no text".into()));
                        }
                        return Ok(SummaryText {
                            text: output,
                            usage,
                        });
                    }
                    CodexRunnerEffect::Fact(PublicWireFact::Event(
                        NormalizedProviderEvent::TokenUsage { usage: spent },
                    )) => usage = Some(spent),
                    CodexRunnerEffect::Fact(PublicWireFact::Event(
                        NormalizedProviderEvent::ProviderFailure { message, .. },
                    )) => failure = Some(message),
                    CodexRunnerEffect::Exited { .. } | CodexRunnerEffect::ResumeUnavailable => {
                        return Err(PortError::Provider(
                            "Codex summary process exited before completion".into(),
                        ));
                    }
                    CodexRunnerEffect::Fact(_)
                    | CodexRunnerEffect::ControlRequest(_)
                    | CodexRunnerEffect::FilesEdited(_)
                    | CodexRunnerEffect::RequestResolved { .. }
                    | CodexRunnerEffect::ProviderTurnStarted
                    | CodexRunnerEffect::SessionState { .. }
                    | CodexRunnerEffect::Steer(_)
                    | CodexRunnerEffect::Settings(_) => {}
                }
            }
        } else {
            thread::sleep(POLL_DELAY);
        }
    }
}

fn uses_a_tool(effect: &CodexRunnerEffect) -> bool {
    matches!(
        effect,
        CodexRunnerEffect::ControlRequest(_)
            | CodexRunnerEffect::Fact(
                PublicWireFact::Lifecycle(
                    NormalizedLifecycleSignal::ToolActivity { .. }
                        | NormalizedLifecycleSignal::CommandPhase { .. }
                        | NormalizedLifecycleSignal::ChildPhase { .. }
                ) | PublicWireFact::Event(
                    NormalizedProviderEvent::ToolInputDelta { .. }
                        | NormalizedProviderEvent::ToolOutputDelta { .. }
                        | NormalizedProviderEvent::ChildStarted { .. }
                        | NormalizedProviderEvent::CommandTerminal { .. }
                )
            )
    )
}

#[cfg(test)]
#[path = "codex_text_only_tests.rs"]
pub(crate) mod text_only_tests;
