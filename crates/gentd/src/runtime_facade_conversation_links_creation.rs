use std::path::Path;

use gent_ports::{
    ConversationArtifactLedger, ConversationDelegationLedger, ConversationLinkLedger,
};
use gent_protocol::{
    AgentChatIntentFrame,
    conversation_links::{ConversationLinkRequestError, LinkedConversationCreate},
};
use gent_runtime::conversation_label_title::label_title;
use gent_types::conversation_delegation::LinkedConversationIsolation;
use gent_types::{
    AgentChatConversationSummary, AgentChatProvider, AgentChatRequestId, AgentChatSelection,
    ConversationActivityFact, ConversationLink, ConversationThreadState, ReceiptId,
};
use sha2::{Digest, Sha256};

use super::{RuntimeFacade, ledger_error, link_error, scope_for};
use crate::{
    agent_chat_intent_error::AgentChatIntentError, api::RuntimeApi,
    workspace_identity::CanonicalWorkspace,
};

const BRANCH_LABEL_CHARS: usize = 32;

impl RuntimeFacade {
    pub(super) fn create_linked_conversation(
        &self,
        input: &LinkedConversationCreate,
    ) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
        let links = self.conversation_links()?;
        let parent = self.thread_state(&input.parent_conversation_id)?;
        self.require_link_depth(&input.parent_conversation_id.0)?;
        let since = links.conversation_projection_head().map_err(ledger_error)?;
        let summary = self.linked_summary(&input.parent_conversation_id.0)?;
        let workspace_path = input
            .workspace_path
            .clone()
            .or_else(|| summary.workspace_path.clone())
            .ok_or_else(|| link_error(ConversationLinkRequestError::UnknownConversation))?;
        let selection = self.linked_selection(
            summary.selection.clone(),
            input.provider,
            input.model.clone(),
        )?;
        self.require_child_within(&summary, &parent, input, selection.provider)?;
        let account_id = input.account_id.clone().or_else(|| {
            summary
                .account_id
                .clone()
                .filter(|_| summary.selection.provider == selection.provider)
        });
        let start = input
            .prompt
            .is_some()
            .then(|| self.reserve_linked_start(&input.parent_conversation_id.0))
            .transpose()?;
        let branch = match input.isolation {
            LinkedConversationIsolation::Worktree => Some(isolated_branch(input)),
            LinkedConversationIsolation::Shared => summary
                .worktree
                .filter(|_| input.workspace_path.is_none())
                .map(|worktree| worktree.branch),
        };
        let created = self.agent_chat_intent(creation(
            input,
            &workspace_path,
            branch,
            selection,
            account_id,
        ))?;
        let Some(AgentChatIntentFrame::Created {
            receipt,
            conversation_id,
            run_id,
            ..
        }) = created.into_iter().next()
        else {
            return Err("linked conversation was not created".into());
        };
        let child = self.thread_state(&conversation_id)?;
        let selection = self.linked_summary(&conversation_id.0)?.selection;
        let host_epoch = self.host_epoch()?;
        let link = ConversationLink {
            parent_conversation_id: input.parent_conversation_id.0.clone(),
            child_conversation_id: conversation_id.0.clone(),
            label: input.label.clone(),
            created_run_id: parent.run_id.clone(),
            created_turn_id: parent.fact_turn_id(),
            created_at_unix_seconds: crate::startup::unix_seconds(),
        };
        links
            .record_conversation_link(
                &link,
                &[
                    ConversationActivityFact::ConversationCreated {
                        scope: scope_for(&parent, host_epoch),
                        child_conversation_id: conversation_id.0.clone(),
                        label: input.label.clone(),
                        workspace_path,
                        selection,
                        origin_tool_use_id: input.origin_tool_use_id.clone(),
                    },
                    ConversationActivityFact::CreatedByConversation {
                        scope: scope_for(&child, host_epoch),
                        parent_conversation_id: input.parent_conversation_id.0.clone(),
                        parent_run_id: parent.run_id.clone(),
                        label: self.conversation_label(&input.parent_conversation_id.0),
                    },
                ],
                &input.request_id.0,
            )
            .map_err(ledger_error)?;
        if let Some(title) = label_title(
            &conversation_id.0,
            &input.label,
            vec![parent.fact_turn_id()],
            format!("label:{}", ReceiptId::new().0),
        ) {
            links
                .create_conversation_artifact(&title)
                .map_err(ledger_error)?;
        }
        if let Some(prompt) = input.prompt.clone() {
            self.agent_chat_intent(AgentChatIntentFrame::SendPrompt {
                request_id: AgentChatRequestId(format!("linked-prompt-{}", input.request_id.0)),
                receipt_id: ReceiptId(format!("linked-prompt-receipt-{}", input.request_id.0)),
                conversation_id: conversation_id.clone(),
                text: prompt,
                attachment_ids: Vec::new(),
            })?;
        }
        drop(start);
        if input.wake_parent && input.wait_seconds.is_none() {
            links
                .arm_conversation_wake(&conversation_id.0, host_epoch, since)
                .map_err(ledger_error)?;
        }
        let awaited = input
            .wait_seconds
            .map(|seconds| {
                self.await_linked(
                    &input.parent_conversation_id,
                    &conversation_id,
                    since,
                    seconds,
                )
                .map(Box::new)
            })
            .transpose()?;
        Ok(vec![AgentChatIntentFrame::LinkedConversationCreated {
            request_id: input.request_id.clone(),
            receipt,
            parent_conversation_id: input.parent_conversation_id.clone(),
            conversation_id,
            run_id,
            label: input.label.clone(),
            awaited,
        }])
    }

    pub(super) fn linked_summary(
        &self,
        conversation_id: &str,
    ) -> Result<AgentChatConversationSummary, AgentChatIntentError> {
        Ok(self
            .agent_chat_reads
            .as_ref()
            .ok_or("agent-chat reads are unavailable")?
            .detail(conversation_id)?
            .summary)
    }

    fn require_child_within(
        &self,
        parent: &AgentChatConversationSummary,
        state: &ConversationThreadState,
        input: &LinkedConversationCreate,
        provider: AgentChatProvider,
    ) -> Result<(), AgentChatIntentError> {
        let director = self.linked_authority(parent, state)?;
        let workspace_id = match &input.workspace_path {
            Some(path) => CanonicalWorkspace::from_path(Path::new(path))
                .ok()
                .map(|workspace| workspace.record().workspace_id.clone()),
            None => state.workspace_id.clone(),
        };
        director
            .inherited(self.workspace_policy(workspace_id.as_deref())?, provider)
            .require_within(&director)
    }
}

fn creation(
    input: &LinkedConversationCreate,
    workspace_path: &str,
    branch: Option<String>,
    selection: AgentChatSelection,
    account_id: Option<String>,
) -> AgentChatIntentFrame {
    let request_id = AgentChatRequestId(format!("linked-create-{}", input.request_id.0));
    let receipt_id = input.receipt_id.clone();
    let workspace_path = workspace_path.to_owned();
    match branch {
        Some(branch) => AgentChatIntentFrame::CreateWorktreeConversation {
            request_id,
            receipt_id,
            workspace_path,
            branch,
            selection,
            account_id,
        },
        None => AgentChatIntentFrame::CreateConversation {
            request_id,
            receipt_id,
            workspace_path,
            selection: Some(selection),
            account_id,
        },
    }
}

fn isolated_branch(input: &LinkedConversationCreate) -> String {
    let slug = input
        .label
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase()
        .chars()
        .take(BRANCH_LABEL_CHARS)
        .collect::<String>();
    let digest = format!("{:x}", Sha256::digest(input.receipt_id.0.as_bytes()));
    ["gent/", slug.trim_matches('-'), "-", &digest[..8]]
        .concat()
        .replace("/-", "/")
}
