use std::path::PathBuf;

use gent_drivers::{codex_prompt_runner::CodexPromptStart, codex_session::CodexTurnOptions};
use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatMode, AgentChatPromptSaved, FrozenConversationContext};

use super::CodexPromptExecution;
use crate::public_driver_runtime::PublicDriversRuntime;

pub(super) struct LaunchSetup {
    working_directory: String,
    workspace_root: PathBuf,
    mode: AgentChatMode,
    selected_mcp_source_names: Vec<String>,
    disallowed_mcp_tools: Vec<String>,
    turn_options: CodexTurnOptions,
    permission: gent_types::PolicyRecord,
    home: gent_drivers::ProviderHome,
}

pub(super) type LaunchKey = (CodexPromptStart, gent_types::PolicyRecord);

impl LaunchSetup {
    pub(super) fn read<L, D, R>(
        runtime: &PublicDriversRuntime<L, D, R>,
        conversation_id: &str,
        run_id: &str,
        tool_source_ids: &[String],
    ) -> Result<Self, RuntimeError>
    where
        L: Clone
            + Ledger
            + gent_ports::RunLifecycleFactLedger
            + ConversationActivityLedger
            + TranscriptLedger
            + AgentChatPromptDispatchLedger
            + gent_ports::AgentChatReadLedger
            + gent_ports::AgentChatRunContextReader
            + gent_ports::ConversationContentReader
            + gent_ports::AgentChatWorkspaceLedger
            + gent_ports::PolicyLedger
            + gent_ports::ToolSourceLedger
            + gent_ports::AttachmentLedger
            + gent_ports::AgentChatConversationConfigLedger,
        D: CodexPromptExecution + Clone,
        R: PublicProviderResolver,
    {
        let run_id = run_id.to_owned();
        let workspace = runtime.workspace_for_run(conversation_id, &run_id)?;
        let working_directory = workspace.canonical_path;
        let workspace_root = std::path::PathBuf::from(&working_directory);
        let selection = runtime.selection_for_run(conversation_id, &run_id)?;
        let selected_sources =
            runtime.validate_tool_sources_for_run(conversation_id, &run_id, tool_source_ids)?;
        let mut selected_mcp_source_names = selected_sources
            .iter()
            .map(|source| source.source_name.clone())
            .collect::<Vec<_>>();
        if !selected_mcp_source_names.is_empty() {
            selected_mcp_source_names
                .extend(crate::standalone_mcp_config::INTERNAL_SERVER_NAMES.map(str::to_owned));
        }
        let home = runtime.home_for_run(
            gent_types::AgentChatProvider::Codex,
            conversation_id,
            &run_id,
            &workspace_root,
        )?;
        let permission = runtime.conversation_policy(conversation_id, &workspace.workspace_id)?;
        runtime.runner().validate_permission_binding(
            gent_types::SandboxPermissionBinding::new(
                conversation_id.to_owned(),
                run_id.clone(),
                permission.clone(),
                runtime.ledger().host_ingress()?.epoch,
            )
            .map_err(|_| {
                gent_ports::PublicProviderRunError::Failed(
                    "invalid provider permission binding".into(),
                )
            })?,
        )?;
        let conversation_config = runtime
            .ledger()
            .current_conversation_config(conversation_id)
            .map_err(|error| gent_ports::PublicProviderRunError::Failed(error.to_string()))?;
        let turn_options =
            gent_drivers::codex_session::CodexTurnOptions::from_selection_with_permissions(
                &selection,
                Some(&working_directory),
                permission.mode,
            )
            .map_err(|error| gent_ports::PublicProviderRunError::Failed(error.to_string()))?
            .with_conversation_config(
                conversation_config
                    .as_ref()
                    .and_then(|config| config.system_prompt.clone()),
                conversation_config
                    .as_ref()
                    .is_some_and(|config| config.append_system_prompt),
            )
            .with_subagent_model(runtime.subagent_model(gent_types::AgentChatProvider::Codex));
        let turn_options = if runtime
            .ledger()
            .agent_chat_conversation_temporary(conversation_id)?
        {
            turn_options.ephemeral()
        } else {
            turn_options
        };
        Ok(Self {
            working_directory,
            workspace_root,
            mode: selection.mode,
            selected_mcp_source_names,
            disallowed_mcp_tools: conversation_config
                .map(|config| config.disallowed_tools)
                .unwrap_or_default(),
            turn_options,
            permission,
            home,
        })
    }

    pub(super) const fn permission(&self) -> &gent_types::PolicyRecord {
        &self.permission
    }

    pub(super) const fn subagent_model(&self) -> Option<&gent_types::SubagentModel> {
        self.turn_options.subagent_model()
    }

    pub(super) fn start<L, D, R>(
        self,
        runtime: &PublicDriversRuntime<L, D, R>,
        prompt: &AgentChatPromptSaved,
        fresh_context: Option<FrozenConversationContext>,
    ) -> Result<CodexPromptStart, RuntimeError>
    where
        L: Clone
            + Ledger
            + gent_ports::RunLifecycleFactLedger
            + ConversationActivityLedger
            + TranscriptLedger
            + AgentChatPromptDispatchLedger
            + gent_ports::AgentChatReadLedger
            + gent_ports::AgentChatRunContextReader
            + gent_ports::ConversationContentReader
            + gent_ports::AgentChatWorkspaceLedger
            + gent_ports::PolicyLedger
            + gent_ports::ToolSourceLedger
            + gent_ports::AttachmentLedger
            + gent_ports::AgentChatConversationConfigLedger,
        D: CodexPromptExecution + Clone,
        R: PublicProviderResolver,
    {
        let interrupted_reply = if fresh_context.is_none() {
            runtime.interrupted_reply_before(&prompt.message)?
        } else {
            None
        };
        let (prompt_text, attachments) =
            provider_input(runtime, &prompt.message, &prompt.run_id.0)?;
        let (start, _) = self.key(runtime, &prompt.message.conversation_id)?;
        Ok(CodexPromptStart {
            prompt: prompt_text,
            fresh_context,
            attachments,
            interrupted_reply,
            ..start
        })
    }

    pub(super) fn key<L, D, R>(
        self,
        runtime: &PublicDriversRuntime<L, D, R>,
        conversation_id: &str,
    ) -> Result<LaunchKey, RuntimeError>
    where
        L: Clone
            + Ledger
            + gent_ports::RunLifecycleFactLedger
            + ConversationActivityLedger
            + TranscriptLedger
            + AgentChatPromptDispatchLedger
            + gent_ports::AgentChatReadLedger
            + gent_ports::AgentChatRunContextReader
            + gent_ports::ConversationContentReader
            + gent_ports::AgentChatWorkspaceLedger
            + gent_ports::PolicyLedger
            + gent_ports::ToolSourceLedger
            + gent_ports::AttachmentLedger
            + gent_ports::AgentChatConversationConfigLedger,
        D: CodexPromptExecution + Clone,
        R: PublicProviderResolver,
    {
        let mcp_servers = runtime
            .runner()
            .codex_mcp_servers()?
            .map(|servers| {
                crate::conversation_scoped_mcp::scoped_servers(
                    &servers,
                    &self.selected_mcp_source_names,
                    conversation_id,
                )
                .map(|scoped| {
                    crate::conversation_scoped_mcp::filter_disallowed_servers(
                        scoped,
                        &self.disallowed_mcp_tools,
                    )
                })
            })
            .transpose()
            .map_err(gent_ports::PublicProviderRunError::Failed)?;
        Ok((
            CodexPromptStart {
                working_directory: Some(self.working_directory),
                workspace_root: self.workspace_root,
                home: self.home,
                workspace_access: gent_types::SandboxWorkspaceAccess::from_mode(self.mode),
                prompt: String::new(),
                fresh_context: None,
                turn_options: self.turn_options,
                attachments: Vec::new(),
                mcp_servers,
                interrupted_reply: None,
            },
            self.permission,
        ))
    }
}

pub(super) fn provider_input<L, D, R>(
    runtime: &PublicDriversRuntime<L, D, R>,
    message: &gent_types::ConversationMessage,
    run_id: &str,
) -> Result<(String, Vec<serde_json::Value>), RuntimeError>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + ConversationActivityLedger
        + TranscriptLedger
        + AgentChatPromptDispatchLedger
        + gent_ports::AttachmentLedger
        + gent_ports::AgentChatWorkspaceLedger,
    D: CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    let text = crate::provider_attachments::delivered_text(&runtime.ledger(), message)?;
    let attachment_metadata = runtime
        .ledger()
        .turn_attachments(&message.turn_id)
        .map_err(|error| {
            gent_ports::PublicProviderRunError::Failed(format!(
                "turn attachments are unavailable: {error}"
            ))
        })?;
    if attachment_metadata.is_empty() {
        return Ok((text, Vec::new()));
    }
    let (attachment_root, codex_attachment_root) = runtime.attachment_roots()?;
    let resolved = crate::provider_attachments::resolve(
        &runtime.ledger(),
        &gent_store::FileAttachmentBlobs::open(attachment_root).map_err(|_| {
            gent_ports::PublicProviderRunError::Failed(
                "provider attachment storage is unavailable".into(),
            )
        })?,
        &message.turn_id,
    )
    .map_err(gent_ports::PublicProviderRunError::Failed)?;
    let images = crate::provider_attachments::codex_local_images(
        &resolved,
        &codex_attachment_root.join(run_id),
    )
    .map_err(gent_ports::PublicProviderRunError::Failed)?;
    let workspace = runtime.workspace_for_run(&message.conversation_id, &message.run_id)?;
    Ok((
        crate::provider_attachments::prompt_with_files(
            &text,
            crate::provider_attachments::turn_files(&resolved),
            std::path::Path::new(&workspace.canonical_path),
            crate::provider_attachments::PUBLIC_INPUT_LIMIT,
        )
        .map_err(gent_ports::PublicProviderRunError::Failed)?,
        images,
    ))
}
