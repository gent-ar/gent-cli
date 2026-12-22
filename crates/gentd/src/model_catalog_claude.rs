use std::{sync::Arc, time::Duration};

use gent_protocol::model_catalog::{CatalogModel, ProviderAvailability};
use gent_types::{AgentChatProvider, ProviderAuthProvider};
use serde_json::Value;

use super::{
    claude_initialize::ClaudeInitialize,
    provider_models,
    service::{
        ModelCatalogSource, PROVIDER_DEFAULT_MODEL, ProviderListing, effort, public_availability,
        reported_efforts,
    },
};
use crate::{provider_auth_api::ProviderAuthPort, provider_launch_budget::ProviderLaunchError};

pub(crate) struct ClaudeModelSource {
    pub(crate) initialize: Arc<ClaudeInitialize>,
    pub(crate) auth: Arc<dyn ProviderAuthPort>,
}

impl ModelCatalogSource for ClaudeModelSource {
    fn provider(&self) -> AgentChatProvider {
        AgentChatProvider::Claude
    }

    fn label(&self) -> &'static str {
        "Claude"
    }

    fn ttl(&self) -> Duration {
        Duration::from_secs(600)
    }

    fn revision(&self) -> Option<String> {
        self.initialize.revision()
    }

    fn load(&self) -> Result<ProviderListing, ProviderLaunchError> {
        let availability = public_availability(self.auth.as_ref(), ProviderAuthProvider::Claude)?;
        if availability != ProviderAvailability::Ready || !self.initialize.installed() {
            return Ok(ProviderListing {
                availability,
                models: Vec::new(),
            });
        }
        let response = self.initialize.load(None, true)?;
        let Some(entries) = response["models"].as_array() else {
            return Err(ProviderLaunchError::Failed(
                "claude did not report its models".into(),
            ));
        };
        Ok(ProviderListing {
            availability,
            models: provider_models::discovered(entries.iter().filter_map(claude_model).collect()),
        })
    }
}

fn claude_model(entry: &Value) -> Option<CatalogModel> {
    let id = entry.get("value")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let (efforts, unrecognized_efforts) = reported_efforts(
        entry
            .get("supportedEffortLevels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    Some(CatalogModel {
        id: id.into(),
        label: entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|label| !label.trim().is_empty())
            .unwrap_or(id)
            .into(),
        description: entry
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.trim().is_empty())
            .map(str::to_owned),
        is_default: entry
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(id == PROVIDER_DEFAULT_MODEL),
        default_effort: entry
            .get("defaultEffortLevel")
            .and_then(Value::as_str)
            .and_then(effort)
            .filter(|default| efforts.contains(default)),
        efforts,
        overflow: entry.get("overflow").and_then(Value::as_bool) == Some(true),
        unrecognized_efforts,
        ..CatalogModel::default()
    })
}

#[cfg(test)]
#[path = "model_catalog_claude_parser_tests.rs"]
mod tests;
