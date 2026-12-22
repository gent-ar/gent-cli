use gent_protocol::AgentChatIntentFrame;
use gent_protocol::model_catalog::{
    ModelCatalog, ModelCatalogFrame, ModelListing, ProviderAvailability, ProviderModelCatalog,
};
use gent_types::{
    AgentChatConversationId, AgentChatConversationWorktree, AgentChatProvider, AgentChatRejection,
    AgentChatRequestId, AgentChatSelection, ReceiptId,
};

use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    runtime_facade::{RuntimeFacade, model_catalog::service::PROVIDER_DEFAULT_MODEL},
};

pub(super) struct CreateLinkedInput {
    pub(super) request_id: AgentChatRequestId,
    pub(super) receipt_id: ReceiptId,
    pub(super) parent_conversation_id: AgentChatConversationId,
    pub(super) workspace_path: Option<String>,
    pub(super) provider: Option<AgentChatProvider>,
    pub(super) model: Option<String>,
    pub(super) label: String,
    pub(super) prompt: Option<String>,
    pub(super) origin_tool_use_id: Option<String>,
    pub(super) wait_seconds: Option<u32>,
}

impl CreateLinkedInput {
    pub(super) fn creation(
        &self,
        workspace_path: &str,
        worktree: Option<AgentChatConversationWorktree>,
        selection: AgentChatSelection,
    ) -> AgentChatIntentFrame {
        let request_id = AgentChatRequestId(format!("linked-create-{}", self.request_id.0));
        let receipt_id = self.receipt_id.clone();
        let workspace_path = workspace_path.to_owned();
        match worktree {
            Some(worktree) => AgentChatIntentFrame::CreateWorktreeConversation {
                request_id,
                receipt_id,
                workspace_path,
                branch: worktree.branch,
                selection,
            },
            None => AgentChatIntentFrame::CreateConversation {
                request_id,
                receipt_id,
                workspace_path,
                selection: Some(selection),
            },
        }
    }
}

impl RuntimeFacade {
    pub(super) fn linked_selection(
        &self,
        parent: AgentChatSelection,
        provider: Option<AgentChatProvider>,
        model: Option<String>,
    ) -> Result<AgentChatSelection, AgentChatIntentError> {
        if provider.is_none() && model.is_none() {
            return Ok(parent);
        }
        let Some(port) = self.model_catalog.as_ref() else {
            return Err(unavailable(&[], provider.unwrap_or(parent.provider)));
        };
        let reply = port
            .exchange(ModelCatalogFrame::ReadModelCatalog {
                request_id: "linked-selection".into(),
                refresh: false,
            })
            .map_err(|rejection| AgentChatIntentError::coded(rejection.code, &rejection.message))?;
        let ModelCatalogFrame::ModelCatalog { catalog, .. } = reply else {
            return Err("the model catalog did not return a catalog".into());
        };
        chosen(&catalog, parent, provider, model)
    }
}

pub(super) fn chosen(
    catalog: &ModelCatalog,
    parent: AgentChatSelection,
    provider: Option<AgentChatProvider>,
    model: Option<String>,
) -> Result<AgentChatSelection, AgentChatIntentError> {
    let provider = provider.unwrap_or(parent.provider);
    if provider == parent.provider && model.as_ref().is_none_or(|model| *model == parent.model) {
        return Ok(parent);
    }
    let entry = catalog
        .providers
        .iter()
        .find(|entry| entry.provider == provider && runnable(entry.availability))
        .ok_or_else(|| unavailable(&catalog.providers, provider))?;
    let model = match model {
        Some(model) => model,
        None if provider == parent.provider => parent.model.clone(),
        None => entry
            .models
            .iter()
            .find(|model| model.is_default)
            .map_or_else(|| PROVIDER_DEFAULT_MODEL.into(), |model| model.id.clone()),
    };
    if entry.listing == ModelListing::Ready && !entry.models.iter().any(|item| item.id == model) {
        let offered = entry
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>();
        return Err(AgentChatIntentError::coded(
            AgentChatRejection::SelectionModelUnavailable.code(),
            &format!(
                "{} does not offer `{model}`; choose one of: {}",
                name(provider),
                offered.join(", ")
            ),
        ));
    }
    Ok(AgentChatSelection {
        provider,
        model,
        ..parent
    })
}

const fn runnable(availability: ProviderAvailability) -> bool {
    matches!(
        availability,
        ProviderAvailability::Ready | ProviderAvailability::Checking
    )
}

fn unavailable(
    providers: &[ProviderModelCatalog],
    provider: AgentChatProvider,
) -> AgentChatIntentError {
    let ready = providers
        .iter()
        .filter(|entry| entry.availability == ProviderAvailability::Ready)
        .map(|entry| name(entry.provider))
        .collect::<Vec<_>>();
    AgentChatIntentError::coded(
        AgentChatRejection::SelectionProviderUnavailable.code(),
        &format!(
            "{} is not installed or not signed in on this computer; ready providers: {}",
            name(provider),
            if ready.is_empty() {
                String::from("none")
            } else {
                ready.join(", ")
            }
        ),
    )
}

fn name(provider: AgentChatProvider) -> String {
    serde_json::to_value(provider)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "runtime_facade_conversation_links_create_tests.rs"]
mod tests;
