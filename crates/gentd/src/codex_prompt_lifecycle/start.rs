use std::collections::BTreeMap;

use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationActivityLedger, Ledger, PublicProviderResolver,
    TranscriptLedger,
};
use gent_protocol::{DependencyProvider, PublicRunOutcome, PublicRunStartRequest};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatPromptSaved, HostEpoch};

use super::{Binding, CodexPromptDispatchOutcome, CodexPromptExecution};
use crate::public_driver_runtime::PublicDriversRuntime;

pub(super) fn prompt<L, D, R>(
    runtime: &PublicDriversRuntime<L, D, R>,
    runner: &D,
    coordinator_id: &str,
    active: &mut BTreeMap<String, Binding>,
    prompt: AgentChatPromptSaved,
    host_epoch: HostEpoch,
) -> Result<CodexPromptDispatchOutcome, RuntimeError>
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
    let run_id = prompt.run_id.0.clone();
    let message_id = prompt.message.message_id.clone();
    let start = super::launch::LaunchSetup::read(
        runtime,
        &prompt.message.conversation_id,
        &run_id,
        &prompt.tool_source_ids,
    )?;
    if runner.has_codex_session(&run_id) {
        return submit(runtime, runner, coordinator_id, active, prompt, host_epoch);
    }
    let fresh_context = runtime.launch_context(&prompt.message)?;
    let upgraded = fresh_context.is_none()
        && (runtime
            .ledger()
            .agent_chat_conversation_temporary(&prompt.message.conversation_id)?
            || !runtime.runs().launched_executable_is_current(&run_id)?);
    let permission = start.permission().clone();
    let subagents = start.subagent_model().cloned();
    runner.prepare_codex_prompt(
        run_id.clone(),
        prompt.message.conversation_id.clone(),
        start.start(runtime, &prompt, fresh_context)?,
    )?;
    if let Err(error) = runtime.begin_prompt_launch(&message_id, coordinator_id, host_epoch) {
        runner.cancel_codex_prompt(&run_id);
        return Err(error);
    }
    let launch = request(&run_id, coordinator_id, host_epoch);
    let response = match runtime.runs().start_or_resume(launch) {
        Ok(response) => response,
        Err(error) => {
            runner.cancel_codex_prompt(&run_id);
            return Err(error);
        }
    };
    match response.outcome {
        PublicRunOutcome::Started | PublicRunOutcome::Resumed => {
            if let Err(error) =
                runtime.confirm_prompt_started(&message_id, coordinator_id, host_epoch)
            {
                let _ = runner.interrupt(&run_id);
                runtime.mark_prompt_unprovable(&message_id, coordinator_id, host_epoch)?;
                return Err(error);
            }
            let applied = runtime.selection_for_run(&prompt.message.conversation_id, &run_id)?;
            active.insert(
                run_id.clone(),
                Binding {
                    prompt,
                    sequence: 0,
                    turns: crate::provider_run_state::RunTurns::prompt_started(),
                    steers: Vec::new(),
                    steer_retry_at: None,
                    unsent_interrupt: None,
                    upgraded,
                    last_dispatch: 0,
                    idle_since: None,
                    awaits_first_input: false,
                    permission,
                    subagents,
                    reconsidered_revision: None,
                    queued_permissions: std::collections::VecDeque::new(),
                    selection: crate::provider_run_state::live_selection::LiveSelection::new(
                        applied,
                    ),
                    edits: crate::agent_chat_checkpoint_api::file_edit_capture::CodexEdits::default(
                    ),
                },
            );
            Ok(CodexPromptDispatchOutcome::Started { run_id })
        }
        PublicRunOutcome::Denied
        | PublicRunOutcome::LeaseContended
        | PublicRunOutcome::Interrupted => {
            runner.cancel_codex_prompt(&run_id);
            runtime.release_unstarted_prompt_launch(&message_id, coordinator_id, host_epoch)?;
            Ok(CodexPromptDispatchOutcome::Empty)
        }
    }
}

fn submit<L, D, R>(
    runtime: &PublicDriversRuntime<L, D, R>,
    runner: &D,
    coordinator_id: &str,
    active: &mut BTreeMap<String, Binding>,
    prompt: AgentChatPromptSaved,
    host_epoch: HostEpoch,
) -> Result<CodexPromptDispatchOutcome, RuntimeError>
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
        + gent_ports::AttachmentLedger
        + gent_ports::AgentChatWorkspaceLedger,
    D: CodexPromptExecution + Clone,
    R: PublicProviderResolver,
{
    let run_id = prompt.run_id.0.clone();
    let message_id = prompt.message.message_id.clone();
    let (prompt_text, attachments) =
        super::launch::provider_input(runtime, &prompt.message, &run_id)?;
    let fresh_context = if active
        .get(&run_id)
        .is_some_and(|binding| binding.awaits_first_input)
    {
        runtime.launch_context(&prompt.message)?
    } else {
        None
    };
    let prompt_text =
        gent_drivers::codex_prompt_runner::fresh_prompt(fresh_context.as_ref(), &prompt_text)?;
    let interrupted_reply = match fresh_context {
        Some(_) => None,
        None => runtime.interrupted_reply_before(&prompt.message)?,
    };
    runtime.begin_prompt_launch(&message_id, coordinator_id, host_epoch)?;
    runner.submit_codex_prompt(
        &run_id,
        &prompt_text,
        &attachments,
        interrupted_reply.as_deref(),
    )?;
    if let Err(error) = runtime.confirm_prompt_started(&message_id, coordinator_id, host_epoch) {
        let _ = runner.interrupt(&run_id);
        runtime.mark_prompt_unprovable(&message_id, coordinator_id, host_epoch)?;
        return Err(error);
    }
    let binding = active
        .get_mut(&run_id)
        .ok_or_else(super::error::missing_binding)?;
    binding.prompt = prompt;
    binding.turns.open_prompt();
    binding.awaits_first_input = false;
    Ok(CodexPromptDispatchOutcome::Started { run_id })
}

pub(super) fn request(
    run_id: &str,
    coordinator_id: &str,
    host_epoch: HostEpoch,
) -> PublicRunStartRequest {
    PublicRunStartRequest {
        run_id: run_id.into(),
        coordinator_id: coordinator_id.into(),
        host_epoch,
        provider: DependencyProvider::Codex,
        executable: "daemon-resolved".into(),
        version: "daemon-resolved".into(),
        compatibility_entry: "daemon-resolved".into(),
    }
}
