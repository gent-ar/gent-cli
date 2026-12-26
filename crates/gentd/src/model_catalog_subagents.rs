use std::sync::{Arc, OnceLock};

use gent_protocol::{
    LocalModelInstallState,
    model_catalog::{
        CatalogModel, ModelCatalog, ProviderModelCatalog, ProviderSubagents, SubagentDefaultReach,
    },
};
use gent_types::{AgentChatProvider, AgentChatRejection, SubagentModel};

use super::{
    service::{ModelCatalogService, PROVIDER_DEFAULT_MODEL},
    transport::ModelCatalogRejection,
};

type Source = dyn Fn(AgentChatProvider) -> Option<SubagentModel> + Send + Sync;

#[derive(Clone, Default)]
pub(crate) struct SubagentModels(Arc<OnceLock<Box<Source>>>);

impl std::fmt::Debug for SubagentModels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SubagentModels")
    }
}

impl SubagentModels {
    pub(crate) fn follow(
        &self,
        source: impl Fn(AgentChatProvider) -> Option<SubagentModel> + Send + Sync + 'static,
    ) {
        let _ = self.0.set(Box::new(source));
    }

    pub(crate) fn of(&self, provider: AgentChatProvider) -> Option<SubagentModel> {
        self.0.get()?(provider)
    }
}

impl ModelCatalogService {
    pub(crate) fn subagent_model(&self, provider: AgentChatProvider) -> Option<SubagentModel> {
        self.snapshot()
            .providers
            .iter()
            .find(|entry| entry.provider == provider)?
            .subagent_model()
            .cloned()
    }

    pub(crate) fn set_subagent_model(
        &self,
        provider: AgentChatProvider,
        choice: Option<SubagentModel>,
    ) -> Result<ModelCatalog, ModelCatalogRejection> {
        if let Some(choice) = &choice {
            let catalog = self.snapshot();
            let offered = catalog
                .providers
                .iter()
                .find(|entry| entry.provider == provider)
                .and_then(|entry| offered(&entry.models, &choice.model));
            if offered.is_none_or(|model| {
                choice
                    .effort
                    .is_some_and(|effort| !model.efforts.contains(&effort))
            }) {
                return Err(ModelCatalogRejection {
                    code: AgentChatRejection::SelectionModelUnavailable.code(),
                    message: format!("`{}` cannot be the sub-agent model", choice.model),
                });
            }
        }
        self.defaults().save_subagent_model(provider, choice)?;
        Ok(self.snapshot())
    }
}

pub(super) fn described(
    entry: &ProviderModelCatalog,
    choice: Option<SubagentModel>,
) -> ProviderModelCatalog {
    let model = choice
        .as_ref()
        .and_then(|choice| offered(&entry.models, &choice.model));
    let unavailable = choice.is_some() && model.is_none();
    let choice = choice.map(|choice| SubagentModel {
        effort: choice
            .effort
            .filter(|effort| model.is_some_and(|model| model.efforts.contains(effort))),
        ..choice
    });
    ProviderModelCatalog {
        subagents: Some(ProviderSubagents {
            reach: reach(entry.provider),
            choice,
            unavailable,
        }),
        ..entry.clone()
    }
}

fn offered<'a>(models: &'a [CatalogModel], id: &str) -> Option<&'a CatalogModel> {
    models.iter().find(|model| {
        model.id == id
            && id != PROVIDER_DEFAULT_MODEL
            && model
                .local
                .as_ref()
                .is_none_or(|local| local.install != LocalModelInstallState::Missing)
    })
}

const fn reach(provider: AgentChatProvider) -> SubagentDefaultReach {
    match provider {
        AgentChatProvider::Claude => SubagentDefaultReach::ExceptExploreAndPlan,
        AgentChatProvider::Codex => SubagentDefaultReach::AllSubagents,
        AgentChatProvider::Claurst => SubagentDefaultReach::LinkedChats,
    }
}

#[cfg(test)]
#[path = "model_catalog_subagents_tests.rs"]
mod tests;
