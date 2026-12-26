use std::{sync::Arc, time::Duration};

use gent_protocol::{
    LocalModelInstallState,
    model_catalog::{
        CatalogModel, LocalModelAvailability, LocalModelFit, LocalModelFitLevel, ModelListing,
        ProviderAvailability,
    },
};
use gent_types::{AgentChatEffort, AgentChatProvider, SubagentModel};

use crate::{
    provider_launch_budget::ProviderLaunchError,
    runtime_facade::model_catalog::{
        defaults::ModelCatalogDefaults,
        service::{ModelCatalogService, ModelCatalogSource, ProviderListing},
    },
};

struct Listed(AgentChatProvider, Vec<CatalogModel>);

impl ModelCatalogSource for Listed {
    fn provider(&self) -> AgentChatProvider {
        self.0
    }
    fn label(&self) -> &'static str {
        "Provider"
    }
    fn ttl(&self) -> Duration {
        Duration::from_secs(600)
    }
    fn load(&self) -> Result<ProviderListing, ProviderLaunchError> {
        Ok(ProviderListing {
            availability: ProviderAvailability::Ready,
            models: self.1.clone(),
        })
    }
}

fn model(id: &str) -> CatalogModel {
    CatalogModel {
        id: id.into(),
        label: id.into(),
        efforts: vec![AgentChatEffort::Low],
        ..CatalogModel::default()
    }
}

fn catalog(directory: &std::path::Path, models: Vec<CatalogModel>) -> ModelCatalogService {
    let sources = AgentChatProvider::ALL
        .into_iter()
        .map(|provider| Arc::new(Listed(provider, models.clone())) as Arc<dyn ModelCatalogSource>)
        .collect();
    let service = ModelCatalogService::new(sources, ModelCatalogDefaults::open(directory));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while service
        .read(false)
        .providers
        .iter()
        .any(|entry| entry.listing != ModelListing::Ready)
    {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    service
}

fn choice(model: &str, effort: Option<AgentChatEffort>) -> SubagentModel {
    SubagentModel {
        model: model.into(),
        effort,
    }
}

#[test]
fn each_provider_keeps_its_own_choice_after_a_restart_until_it_is_unset() {
    let directory = tempfile::tempdir().unwrap();
    let chosen = choice("cheap", Some(AgentChatEffort::Low));
    let service = catalog(directory.path(), vec![model("cheap")]);
    for entry in service.snapshot().providers {
        let subagents = entry.subagents.unwrap();
        assert_eq!((subagents.choice, subagents.unavailable), (None, false));
        assert_eq!(service.subagent_model(entry.provider), None);
        service
            .set_subagent_model(entry.provider, Some(chosen.clone()))
            .unwrap();
    }
    service
        .set_subagent_model(AgentChatProvider::Codex, None)
        .unwrap();

    let reopened = catalog(directory.path(), vec![model("cheap")]);
    for provider in AgentChatProvider::ALL {
        let expected = (provider != AgentChatProvider::Codex).then(|| chosen.clone());
        assert_eq!(reopened.subagent_model(provider), expected);
    }
}

#[test]
fn a_model_the_provider_stopped_offering_is_shown_but_not_used() {
    let directory = tempfile::tempdir().unwrap();
    let provider = AgentChatProvider::Claude;
    catalog(directory.path(), vec![model("old"), model("new")])
        .set_subagent_model(provider, Some(choice("old", None)))
        .unwrap();

    let service = catalog(directory.path(), vec![model("new")]);
    let entry = service
        .snapshot()
        .providers
        .into_iter()
        .find(|entry| entry.provider == provider)
        .unwrap();
    let subagents = entry.subagents.unwrap();
    assert_eq!(subagents.choice, Some(choice("old", None)));
    assert!(subagents.unavailable);
    assert_eq!(service.subagent_model(provider), None);
}

#[test]
fn an_effort_the_model_stopped_offering_is_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let provider = AgentChatProvider::Codex;
    catalog(directory.path(), vec![model("kept")])
        .set_subagent_model(provider, Some(choice("kept", Some(AgentChatEffort::Low))))
        .unwrap();
    let without_efforts = CatalogModel {
        efforts: Vec::new(),
        ..model("kept")
    };
    assert_eq!(
        catalog(directory.path(), vec![without_efforts]).subagent_model(provider),
        Some(choice("kept", None))
    );
}

#[test]
fn a_model_that_cannot_run_a_sub_agent_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let missing = CatalogModel {
        local: Some(LocalModelAvailability {
            size_bytes: 1,
            install: LocalModelInstallState::Missing,
            removable: true,
            file_name: Some("missing.gguf".into()),
            fit: LocalModelFit {
                level: LocalModelFitLevel::Good,
                min_memory_bytes: 1,
                recommended_memory_bytes: 1,
                host_memory_bytes: 1,
                host_gpu_memory_bytes: None,
                download_bytes: 1,
                info: None,
            },
        }),
        ..model("missing")
    };
    let service = catalog(
        directory.path(),
        vec![model("default"), model("listed"), missing],
    );
    for refused in [
        choice("default", None),
        choice("unlisted", None),
        choice("missing", None),
        choice("listed", Some(AgentChatEffort::Max)),
    ] {
        let rejection = service
            .set_subagent_model(AgentChatProvider::Claurst, Some(refused))
            .unwrap_err();
        assert_eq!(rejection.code, "selectionModelUnavailable");
    }
    assert_eq!(service.subagent_model(AgentChatProvider::Claurst), None);
}
