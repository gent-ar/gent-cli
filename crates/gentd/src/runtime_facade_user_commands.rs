use gent_protocol::{
    AgentChatIntentFrame, AgentChatUserCommandStarted, AgentChatUserCommandStopRequested,
    MAX_USER_COMMAND_BYTES,
};
use gent_runtime::RuntimeError;
use gent_types::{AgentChatRejection, HostEpoch};

use super::RuntimeFacade;
use crate::agent_chat_intent_error::AgentChatIntentError;
use crate::user_command_runner::UserCommandLaunch;

impl RuntimeFacade {
    pub(super) fn user_command_intent(
        &self,
        host_epoch: HostEpoch,
        frame: &AgentChatIntentFrame,
    ) -> Result<Option<AgentChatIntentFrame>, AgentChatIntentError> {
        match frame {
            AgentChatIntentFrame::RunUserCommand(run) => {
                let commands = self
                    .user_commands
                    .as_ref()
                    .ok_or("agent-chat authority is disabled")?;
                if run.command.trim().is_empty()
                    || run.command.len() > MAX_USER_COMMAND_BYTES
                    || run.command.contains('\0')
                {
                    return Err(AgentChatRejection::UserCommandInvalid.into());
                }
                let started = self
                    .transcript_import_ledger
                    .start_user_command(
                        &run.receipt_id,
                        host_epoch,
                        &run.conversation_id,
                        &run.command,
                    )
                    .map_err(RuntimeError::Ledger)?;
                if started.fresh {
                    commands.run(
                        self.transcript_import_ledger.clone(),
                        UserCommandLaunch {
                            conversation_id: run.conversation_id.0.clone(),
                            command_id: started.command_id.clone(),
                            command: run.command.clone(),
                            workspace_path: working_directory(started.workspace_path),
                        },
                    );
                }
                Ok(Some(AgentChatIntentFrame::UserCommandStarted(
                    AgentChatUserCommandStarted {
                        request_id: run.request_id.clone(),
                        receipt: started.receipt,
                        conversation_id: run.conversation_id.clone(),
                        command_id: started.command_id,
                    },
                )))
            }
            AgentChatIntentFrame::StopUserCommand(stop) => {
                let commands = self
                    .user_commands
                    .as_ref()
                    .ok_or("agent-chat authority is disabled")?;
                let receipt = self
                    .transcript_import_ledger
                    .request_user_command_stop(
                        &stop.receipt_id,
                        host_epoch,
                        &stop.conversation_id,
                        &stop.command_id,
                    )
                    .map_err(RuntimeError::Ledger)?;
                commands.stop(&stop.command_id);
                Ok(Some(AgentChatIntentFrame::UserCommandStopRequested(
                    AgentChatUserCommandStopRequested {
                        request_id: stop.request_id.clone(),
                        receipt,
                        conversation_id: stop.conversation_id.clone(),
                        command_id: stop.command_id.clone(),
                    },
                )))
            }
            _ => Ok(None),
        }
    }
}

fn working_directory(workspace: Option<String>) -> Option<std::path::PathBuf> {
    workspace.map(Into::into).or_else(|| {
        directories::BaseDirs::new().map(|directories| directories.home_dir().to_path_buf())
    })
}

#[cfg(test)]
#[path = "runtime_facade_user_commands_tests.rs"]
mod tests;
