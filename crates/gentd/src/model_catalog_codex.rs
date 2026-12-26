use std::{sync::Arc, time::Duration};

use gent_drivers::{
    PublicProvider, message_encoding::encode_codex_handshake, supervisor::ProviderProcess,
};
use gent_protocol::model_catalog::{CatalogModel, ProviderAvailability};
use gent_types::{AgentChatProvider, ProviderAuthProvider};
use serde_json::{Value, json};

use super::{
    probe::{ProbeStep, ProviderProbe},
    provider_models,
    service::{
        ModelCatalogSource, ProviderListing, account_revision, default_home, effort,
        public_availability, reported_efforts,
    },
};
use crate::{provider_auth_api::ProviderAuthPort, provider_launch_budget::ProviderLaunchError};

const HANDSHAKE_REQUEST_ID: u64 = 1;
const FIRST_PAGE_REQUEST_ID: u64 = 2;
const MAX_PAGES: u64 = 8;

pub(crate) struct CodexModelSource {
    pub(crate) lifecycle_control:
        Option<crate::ordinary_lifecycle_control::OrdinaryLifecycleControl>,
    pub(crate) executables: crate::provider_executables::ProviderExecutables,
    pub(crate) auth: Arc<dyn ProviderAuthPort>,
    pub(crate) accounts: Option<crate::provider_accounts::ProviderAccounts>,
    pub(crate) timeout: Duration,
}

impl ModelCatalogSource for CodexModelSource {
    fn provider(&self) -> AgentChatProvider {
        AgentChatProvider::Codex
    }

    fn label(&self) -> &'static str {
        "Codex"
    }

    fn ttl(&self) -> Duration {
        Duration::from_secs(600)
    }

    fn revision(&self) -> Option<String> {
        account_revision(
            self.executables.revision(AgentChatProvider::Codex),
            self.accounts.as_ref(),
            AgentChatProvider::Codex,
        )
    }

    fn load(&self) -> Result<ProviderListing, ProviderLaunchError> {
        let availability = public_availability(self.auth.as_ref(), ProviderAuthProvider::Codex)?;
        let Some(executable) = self
            .executables
            .executable(AgentChatProvider::Codex)
            .filter(|_| availability == ProviderAvailability::Ready)
        else {
            return Ok(ProviderListing {
                availability,
                models: Vec::new(),
            });
        };
        let mut opening =
            encode_codex_handshake(HANDSHAKE_REQUEST_ID).map_err(|error| error.to_string())?;
        opening.push(model_list_request(FIRST_PAGE_REQUEST_ID, None)?);
        let mut listing = ModelListPages::default();
        let models = ProviderProbe {
            lifecycle_control: self.lifecycle_control.clone(),
            provider: PublicProvider::Codex,
            executable,
            arguments: gent_drivers::launch_spec::codex_app_server_arguments(),
            timeout: self.timeout,
            workspace_root: None,
            home: default_home(self.accounts.as_ref(), AgentChatProvider::Codex)?,
        }
        .exchange(&opening, |value, process| listing.accept(value, process))?;
        Ok(ProviderListing {
            availability,
            models: provider_models::discovered(models),
        })
    }
}

#[derive(Default)]
pub(crate) struct ModelListPages {
    models: Vec<CatalogModel>,
    page: u64,
}

impl ModelListPages {
    pub(crate) fn accept(
        &mut self,
        frame: &Value,
        process: &dyn ProviderProcess,
    ) -> Result<ProbeStep<Vec<CatalogModel>>, String> {
        let expected = FIRST_PAGE_REQUEST_ID + self.page;
        if frame.get("id").and_then(Value::as_u64) != Some(expected) {
            return Ok(ProbeStep::Continue);
        }
        if let Some(error) = frame.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("model/list failed");
            return Err(format!("codex could not list models: {message}"));
        }
        let result = &frame["result"];
        let entries = result["data"]
            .as_array()
            .ok_or("codex returned an invalid model list")?;
        for model in entries.iter().filter_map(codex_model) {
            if !self.models.iter().any(|known| known.id == model.id) {
                self.models.push(model);
            }
        }
        let cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty());
        match cursor {
            Some(cursor) if self.page + 1 < MAX_PAGES => {
                self.page += 1;
                process
                    .write_frame(&model_list_request(expected + 1, Some(cursor))?)
                    .map_err(|error| error.to_string())?;
                Ok(ProbeStep::Continue)
            }
            Some(_) => Err(
                "codex model catalog is incomplete: pagination exceeded its bounded page limit"
                    .into(),
            ),
            None => Ok(ProbeStep::Done(std::mem::take(&mut self.models))),
        }
    }
}

fn model_list_request(id: u64, cursor: Option<&str>) -> Result<Vec<u8>, String> {
    let mut frame = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "model/list",
        "params": {"cursor": cursor, "includeHidden": false},
    }))
    .map_err(|error| error.to_string())?;
    frame.push(b'\n');
    Ok(frame)
}

fn codex_model(entry: &Value) -> Option<CatalogModel> {
    if entry.get("hidden").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let id = entry
        .get("model")
        .or_else(|| entry.get("id"))?
        .as_str()?
        .trim();
    if id.is_empty() {
        return None;
    }
    let (efforts, unrecognized_efforts) = reported_efforts(
        entry
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| option.get("reasoningEffort").and_then(Value::as_str)),
    );
    let default_effort = entry
        .get("defaultReasoningEffort")
        .and_then(Value::as_str)
        .and_then(effort)
        .filter(|default| efforts.contains(default));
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
        is_default: entry.get("isDefault").and_then(Value::as_bool) == Some(true),
        efforts,
        default_effort,
        input_modalities: entry
            .get("inputModalities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        unrecognized_efforts,
        ..CatalogModel::default()
    })
}

#[cfg(test)]
#[path = "model_catalog_codex_pagination_tests.rs"]
mod pagination_tests;
