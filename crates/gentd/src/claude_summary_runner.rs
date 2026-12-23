use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use crate::conversation_summary_log::SummarySubject;
use crate::provider_accounts::{ProviderAccounts, account_home};
use crate::text_only_run::{TEXT_RUNTIME, TextOnlyRun};
use gent_drivers::{
    PublicProvider, SystemLauncher,
    claude_turn_options::ClaudeTurnOptions,
    interrupt::{ProcessTreeControl, ProcessTreeSignal},
    launch_spec::{LaunchIntent, arguments},
    message_encoding::{PublicSession, encode_user_message},
    supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess},
};
use gent_ports::{ConversationSummaryRunner, PortError, PublicProviderResolver, SummaryText};
use gent_types::{AgentChatProvider, Command, HostEpoch, ReceiptId, SandboxWorkspaceAccess};

#[path = "claude_reply.rs"]
mod reply;
use reply::ClaudeReply;

const DIAGNOSTIC_CAPTURE_BYTES: usize = 16 * 1024;
const MAX_RUNTIME: Duration = crate::provider_launch_budget::launch_budget(Duration::from_secs(30));

#[derive(Clone)]
pub(crate) struct ClaudeSummaryRunner {
    launcher: SystemLauncher,
    resolver: Arc<dyn PublicProviderResolver>,
    accounts: Option<ProviderAccounts>,
    text_only: Option<TextOnlyRun>,
    subject: Option<SummarySubject>,
}

impl std::fmt::Debug for ClaudeSummaryRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClaudeSummaryRunner")
            .finish_non_exhaustive()
    }
}

impl ClaudeSummaryRunner {
    pub(crate) fn new(
        resolver: Arc<dyn PublicProviderResolver>,
        accounts: Option<ProviderAccounts>,
    ) -> Self {
        Self {
            launcher: crate::node_runtime_lock::standalone_provider_launcher(
                DIAGNOSTIC_CAPTURE_BYTES,
            ),
            resolver,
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
            text_only: Some(run),
            ..self
        }
    }
}

impl ConversationSummaryRunner for ClaudeSummaryRunner {
    fn run_summary(
        &self,
        provider: &str,
        account_id: Option<&str>,
        model_version: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError> {
        if provider != "claude"
            || model_version.trim().is_empty()
            || model_version.contains('\0')
            || prompt.trim().is_empty()
        {
            return Err(PortError::Unavailable(
                "Claude summary request is invalid".into(),
            ));
        }
        let mut launch_arguments = arguments("claude", &LaunchIntent::Start)
            .map_err(|error| PortError::Provider(error.to_string()))?;
        ClaudeTurnOptions::summary(model_version)
            .map_err(|error| PortError::Provider(error.to_string()))?
            .append_arguments(&mut launch_arguments);
        let lock = self
            .resolver
            .resolve("claude")
            .map_err(|error| PortError::Unavailable(error.to_string()))?;
        let home = account_home(
            self.accounts.as_ref(),
            AgentChatProvider::Claude,
            account_id,
            None,
        )?;
        let launch = ProviderLaunch {
            home,
            permission_binding: None,
            run_id: None,
            executable: PathBuf::from(&lock.canonical_path),
            lock,
            provider: "claude".into(),
            arguments: launch_arguments,
            intent: LaunchIntent::Start,
            workspace_root: self
                .text_only
                .as_ref()
                .map(|run| run.directory().to_path_buf()),
            workspace_access: SandboxWorkspaceAccess::ReadOnly,
        };
        let process = self
            .launcher
            .launch(&launch)
            .map_err(|error| PortError::Provider(error.to_string()))?;
        let command = Command {
            receipt_id: ReceiptId::new(),
            idempotency_key: ReceiptId::new().0,
            host_epoch: HostEpoch(0),
            kind: "userMessage".into(),
            payload: serde_json::json!({"prompt": prompt}),
        };
        let input = encode_user_message(
            PublicProvider::Claude,
            &PublicSession::ClaudeStream,
            &command,
        )
        .map_err(|error| PortError::Provider(error.to_string()))?;
        process
            .write_frame(&input)
            .map_err(|error| PortError::Provider(error.to_string()))?;
        process
            .close_stdin()
            .map_err(|error| PortError::Provider(error.to_string()))?;
        let deadline = Instant::now()
            + self
                .text_only
                .as_ref()
                .map_or(MAX_RUNTIME, |_| TEXT_RUNTIME);
        let mut reply = ClaudeReply::new()?;
        loop {
            while let Some(chunk) = process
                .next_stdout_chunk()
                .map_err(|error| PortError::Provider(error.to_string()))?
            {
                reply.push(&chunk);
            }
            if process
                .try_exit_code()
                .map_err(|error| PortError::Provider(error.to_string()))?
                .is_some()
            {
                break;
            }
            if Instant::now() >= deadline {
                let _ = process.signal_tree(ProcessTreeSignal::Kill);
                return Err(PortError::Provider(
                    "Claude did not finish its answer in time".into(),
                ));
            }
            let wanted = self
                .text_only
                .as_ref()
                .map_or(Ok(()), TextOnlyRun::require_requester)
                .and_then(|()| {
                    self.subject
                        .as_ref()
                        .map_or(Ok(()), SummarySubject::require_listed)
                });
            if let Err(left) = wanted {
                let _ = process.signal_tree(ProcessTreeSignal::Kill);
                return Err(left);
            }
            thread::sleep(Duration::from_millis(5));
        }
        while let Some(chunk) = process
            .next_stdout_chunk()
            .map_err(|error| PortError::Provider(error.to_string()))?
        {
            reply.push(&chunk);
        }
        reply.finish()
    }
}
