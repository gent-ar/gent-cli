use std::path::Path;

use gent_protocol::AgentChatIntentFrame;
use gent_runtime::{
    AgentChatConversationRequest, AgentChatConversationResult, AgentChatConversationService,
    AgentChatSelectionGate,
};
use gent_types::{AgentChatConversationWorktree, HostEpoch};

use crate::{
    agent_chat_intent_error::AgentChatIntentError, workspace_identity::CanonicalWorkspace,
};

pub(super) fn create<L, G>(
    service: &AgentChatConversationService<L, G>,
    host_epoch: HostEpoch,
    frame: AgentChatIntentFrame,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError>
where
    L: gent_ports::AgentChatLedger + gent_ports::AgentChatWorkspaceLedger,
    G: AgentChatSelectionGate,
{
    let (request_id, receipt_id, workspace_path, branch, selection, account_id, temporary) =
        match frame {
            AgentChatIntentFrame::CreateConversation {
                request_id,
                receipt_id,
                workspace_path,
                selection,
                account_id,
                temporary,
            } => (
                request_id,
                receipt_id,
                workspace_path,
                None,
                selection.ok_or("agent-chat conversation creation requires a model selection")?,
                account_id,
                temporary,
            ),
            AgentChatIntentFrame::CreateWorktreeConversation {
                request_id,
                receipt_id,
                workspace_path,
                branch,
                selection,
                account_id,
            } => (
                request_id,
                receipt_id,
                workspace_path,
                Some(branch),
                selection,
                account_id,
                false,
            ),
            _ => return Err("only conversation creation frames create conversations".into()),
        };
    crate::workspace_identity::require_directory(&workspace_path)?;
    let workspace = CanonicalWorkspace::from_path(Path::new(&workspace_path))
        .map_err(|_| "agent-chat workspace must be an accessible local directory".to_owned())?;
    let request = AgentChatConversationRequest {
        request_id: request_id.clone(),
        receipt_id,
        host_epoch,
        selection,
        workspace: workspace.record().clone(),
        account_id,
        temporary,
    };
    let result = match branch {
        Some(branch) => {
            service.create_in_worktree(&request, &worktree(&workspace_path, &branch)?)?
        }
        None => service.create(&request)?,
    };
    match result {
        AgentChatConversationResult::Created(created) => Ok(vec![AgentChatIntentFrame::Created {
            request_id,
            receipt: created.receipt,
            conversation_id: created.conversation_id,
            run_id: created.run_id,
        }]),
        AgentChatConversationResult::DeniedObserver => {
            Err("agent-chat authority is disabled".into())
        }
    }
}

fn worktree(
    workspace_path: &str,
    branch: &str,
) -> Result<AgentChatConversationWorktree, AgentChatIntentError> {
    crate::workspace_git_api::conversation_worktree(Path::new(workspace_path), branch)
        .map_err(|failure| AgentChatIntentError::coded(failure.code.as_str(), &failure.message))
}
