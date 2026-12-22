use std::sync::{Mutex, MutexGuard, PoisonError};

use gent_ports::{
    AgentChatConversationConfigLedger, ConversationDelegationLedger, ConversationLinkLedger,
    PolicyLedger,
};
use gent_protocol::conversation_links::ConversationLinkRequestError;
use gent_types::conversation_delegation::MAX_RUNNING_LINKED_CONVERSATIONS;
use gent_types::{
    AgentChatConversationSummary, AgentChatMode, AgentChatProvider, Containment,
    ConversationThreadState, MAX_CONVERSATION_LINK_DEPTH, PolicyRecord, PolicyScope,
};

use super::{RuntimeFacade, ledger_error, link_error};
use crate::agent_chat_intent_error::AgentChatIntentError;

static LINKED_STARTS: Mutex<()> = Mutex::new(());

pub(super) struct LinkedAuthority {
    policy: Option<PolicyRecord>,
    provider: AgentChatProvider,
    mode: AgentChatMode,
    containment: Containment,
    disallowed_tools: Vec<String>,
}

impl LinkedAuthority {
    pub(super) fn inherited(
        &self,
        policy: Option<PolicyRecord>,
        provider: AgentChatProvider,
    ) -> Self {
        Self {
            policy,
            provider,
            mode: self.mode,
            containment: self.containment,
            disallowed_tools: self.disallowed_tools.clone(),
        }
    }

    fn excess_over(&self, director: &Self) -> Option<&'static str> {
        let covered = match (&self.policy, &director.policy) {
            (Some(own), Some(other)) => {
                own.workspace_id == other.workspace_id || own.grants_at_most(other)
            }
            (own, _) => own.is_none(),
        };
        if !covered {
            return Some("its workspace has a broader permission policy");
        }
        if self.mode as u8 > director.mode as u8 {
            return Some("it runs in a broader mode");
        }
        if director.containment == Containment::Sandboxed && !self.containment.requires_sandbox() {
            return Some("it does not run in the sandbox");
        }
        let enforced = self.provider == AgentChatProvider::Claude
            || self.provider == director.provider
            || director.disallowed_tools.is_empty();
        let kept = director
            .disallowed_tools
            .iter()
            .all(|tool| self.disallowed_tools.contains(tool));
        (!enforced || !kept).then_some("it may use tools this chat may not")
    }

    pub(super) fn require_within(&self, director: &Self) -> Result<(), AgentChatIntentError> {
        let Some(excess) = self.excess_over(director) else {
            return Ok(());
        };
        let refused = ConversationLinkRequestError::PermissionExceeded;
        Err(AgentChatIntentError::coded(
            refused.code(),
            &format!("{refused}: {excess}"),
        ))
    }
}

impl RuntimeFacade {
    pub(super) fn linked_authority(
        &self,
        summary: &AgentChatConversationSummary,
        state: &ConversationThreadState,
    ) -> Result<LinkedAuthority, AgentChatIntentError> {
        let disallowed_tools = self
            .conversation_links()?
            .current_conversation_config(&summary.conversation_id)
            .map_err(ledger_error)?
            .map(|config| config.disallowed_tools)
            .unwrap_or_default();
        Ok(LinkedAuthority {
            policy: self.workspace_policy(state.workspace_id.as_deref())?,
            provider: summary.selection.provider,
            mode: summary.selection.mode,
            containment: summary.containment,
            disallowed_tools,
        })
    }

    pub(super) fn workspace_policy(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Option<PolicyRecord>, AgentChatIntentError> {
        workspace_id.map_or(Ok(None), |workspace_id| {
            self.conversation_links()?
                .current_policy(workspace_id, PolicyScope::ProviderPermissions)
                .map_err(ledger_error)
        })
    }

    pub(super) fn reserve_linked_start(
        &self,
        conversation_id: &str,
    ) -> Result<MutexGuard<'static, ()>, AgentChatIntentError> {
        let reserved = LINKED_STARTS.lock().unwrap_or_else(PoisonError::into_inner);
        let running = self
            .conversation_links()?
            .running_linked_conversations(conversation_id)
            .map_err(ledger_error)?;
        if running >= MAX_RUNNING_LINKED_CONVERSATIONS {
            return Err(link_error(
                ConversationLinkRequestError::ConcurrencyExceeded,
            ));
        }
        Ok(reserved)
    }

    pub(super) fn require_link_depth(
        &self,
        conversation_id: &str,
    ) -> Result<(), AgentChatIntentError> {
        if self.ancestors(conversation_id)?.len() >= MAX_CONVERSATION_LINK_DEPTH {
            return Err(link_error(ConversationLinkRequestError::DepthExceeded));
        }
        Ok(())
    }

    pub(super) fn ancestors(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<String>, AgentChatIntentError> {
        let mut chain = Vec::new();
        while let Some(link) = self
            .conversation_links()?
            .read_conversation_parent(chain.last().map_or(conversation_id, String::as_str))
            .map_err(ledger_error)?
        {
            chain.push(link.parent_conversation_id);
        }
        Ok(chain)
    }

    pub(super) fn require_addressable(
        &self,
        from: &ConversationThreadState,
        target: &ConversationThreadState,
    ) -> Result<(), AgentChatIntentError> {
        if from.workspace_id.is_some() && from.workspace_id == target.workspace_id
            || self.is_child_of(&target.conversation_id, &from.conversation_id)?
            || self.is_child_of(&from.conversation_id, &target.conversation_id)?
        {
            return Ok(());
        }
        Err(AgentChatIntentError {
            code: "conversationForeignWorkspace",
            message: "a conversation may only address conversations in its own workspace, its \
                      parent and its children"
                .into(),
            details: None,
        })
    }

    pub(super) fn is_child_of(
        &self,
        child: &str,
        parent: &str,
    ) -> Result<bool, AgentChatIntentError> {
        Ok(self
            .conversation_links()?
            .read_conversation_parent(child)
            .map_err(ledger_error)?
            .is_some_and(|link| link.parent_conversation_id == parent))
    }
}

#[cfg(test)]
#[path = "runtime_facade_conversation_links_authority_tests.rs"]
mod tests;
