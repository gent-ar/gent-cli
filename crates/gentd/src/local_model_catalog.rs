use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::local_model_catalog::llama_runtime::LlamaRuntimeRelease;

const SHIPPED_CATALOGUE: &str = include_str!("../models.json");
const SHIPPED_TEMPLATES: [(&str, &str); 3] = [
    (
        "hermes-3-tool-use.jinja",
        include_str!("../templates/hermes-3-tool-use.jinja"),
    ),
    (
        "qwen2.5-tool-use.jinja",
        include_str!("../templates/qwen2.5-tool-use.jinja"),
    ),
    (
        "qwen3-tool-use.jinja",
        include_str!("../templates/qwen3-tool-use.jinja"),
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalModelCatalog {
    revision: u64,
    models: Vec<LocalModelRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalModelRecord {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) provider_model_id: String,
    pub(crate) size_bytes: u64,
    pub(crate) sha256: String,
    pub(crate) context_tokens: u32,
    pub(crate) memory: ModelMemory,
    pub(crate) info: Option<String>,
    pub(crate) agent_profile: LocalAgentProfile,
    pub(crate) chat_template: Option<ChatTemplate>,
    pub(crate) reasoning_efforts: Option<ReasoningEfforts>,
    pub(crate) llama_runtime: Option<LlamaRuntimeRelease>,
    pub(crate) source: LocalModelSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModelMemory {
    pub(crate) minimum_bytes: u64,
    pub(crate) recommended_bytes: u64,
}

impl ModelMemory {
    const COMPUTE_RESERVE_BYTES: u64 = 512 * 1024 * 1024;

    pub(crate) const fn estimate(weights_bytes: u64, kv_cache_bytes: u64) -> Self {
        let minimum_bytes = weights_bytes
            .saturating_add(kv_cache_bytes)
            .saturating_add(Self::COMPUTE_RESERVE_BYTES);
        Self {
            minimum_bytes,
            recommended_bytes: minimum_bytes.saturating_add(weights_bytes / 2),
        }
    }

    pub(crate) const fn from_recommended(weights_bytes: u64, recommended_bytes: u64) -> Self {
        Self {
            minimum_bytes: recommended_bytes.saturating_sub(weights_bytes / 2),
            recommended_bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatTemplate {
    pub(crate) file: String,
    pub(crate) contents: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReasoningEfforts {
    pub(crate) high: String,
    pub(crate) xhigh: String,
    pub(crate) max: String,
    pub(crate) ultra: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CuratedFile {
    pub(crate) huggingface_url: String,
    pub(crate) local_filename: String,
    pub(crate) size_bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocalModelSource {
    Curated {
        files: Vec<CuratedFile>,
    },
    UserFile {
        path: PathBuf,
        modified_unix_nanos: u128,
    },
}

impl LocalModelRecord {
    pub(crate) fn curated(&self) -> Option<&[CuratedFile]> {
        match &self.source {
            LocalModelSource::Curated { files } => Some(files),
            LocalModelSource::UserFile { .. } => None,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn primary_file_bytes(&self) -> u64 {
        self.curated()
            .and_then(<[CuratedFile]>::first)
            .map_or(self.size_bytes, |file| file.size_bytes)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LocalAgentProfile {
    Compact,
    Full,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum LocalModelCatalogError {
    #[error("local model catalogue is malformed")]
    Malformed,
    #[error("local model catalogue has invalid record `{0}`")]
    InvalidRecord(String),
    #[error("local model catalogue repeats model `{0}`")]
    Duplicate(String),
    #[error("local model catalogue template for `{0}` is missing or does not match its SHA-256")]
    TemplateMismatch(String),
    #[error("local model catalogue llama.cpp release is invalid")]
    InvalidLlamaRelease,
}

impl LocalModelCatalog {
    pub(crate) fn shipped() -> Result<Self, LocalModelCatalogError> {
        Self::from_json(SHIPPED_CATALOGUE)
    }

    pub(crate) fn from_json(source: &str) -> Result<Self, LocalModelCatalogError> {
        serde_json::from_str::<serde_json::Value>(source)
            .map_err(|_| LocalModelCatalogError::Malformed)
            .and_then(Self::from_value)
    }

    pub(crate) fn from_value(value: serde_json::Value) -> Result<Self, LocalModelCatalogError> {
        let document = serde_json::from_value::<document::CatalogDocument>(value)
            .map_err(|_| LocalModelCatalogError::Malformed)?;
        Ok(Self {
            revision: document.revision,
            models: document.records(crate::local_model_catalog::llama_runtime::current_target())?,
        })
    }

    #[must_use]
    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub(crate) fn models(&self) -> &[LocalModelRecord] {
        &self.models
    }

    #[must_use]
    pub(crate) fn model(&self, id: &str) -> Option<&LocalModelRecord> {
        self.models.iter().find(|model| model.id == id)
    }
}

fn shipped_template(file: &str) -> Option<&'static str> {
    SHIPPED_TEMPLATES
        .iter()
        .find(|(name, _)| *name == file)
        .map(|(_, contents)| *contents)
}

#[path = "local_model_catalog_document.rs"]
mod document;
pub(crate) use document::sha256 as document_sha256;

#[path = "local_model_llama_runtime.rs"]
pub(crate) mod llama_runtime;

#[path = "local_model_fit.rs"]
pub(crate) mod fit;

#[path = "local_model_catalog_published.rs"]
pub(crate) mod published;

#[cfg(test)]
#[path = "local_model_catalog_tests.rs"]
mod tests;
