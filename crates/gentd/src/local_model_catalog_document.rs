use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    ChatTemplate, CuratedFile, LocalAgentProfile, LocalModelCatalogError, LocalModelRecord,
    LocalModelSource, ModelMemory, ReasoningEfforts, shipped_template,
};
use crate::local_model_catalog::llama_runtime::LlamaCppDocument;

const MAX_FILES: usize = 16;
const MAX_INFO_BYTES: usize = 240;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogDocument {
    #[serde(default)]
    pub(super) revision: u64,
    #[serde(default)]
    llama_cpp: Option<LlamaCppDocument>,
    #[serde(default)]
    templates: BTreeMap<String, String>,
    models: Vec<ModelDocument>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelDocument {
    id: String,
    label: String,
    provider_model_id: String,
    files: Vec<CuratedFile>,
    context_tokens: u32,
    min_memory_bytes: u64,
    recommended_memory_bytes: u64,
    #[serde(default)]
    info: Option<String>,
    agent_profile: LocalAgentProfile,
    #[serde(default)]
    chat_template: Option<TemplateReference>,
    #[serde(default)]
    reasoning_efforts: Option<ReasoningEfforts>,
    #[serde(default)]
    requires_llama_build: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateReference {
    file: String,
    sha256: String,
}

impl CatalogDocument {
    pub(super) fn records(
        self,
        target: Option<&str>,
    ) -> Result<Vec<LocalModelRecord>, LocalModelCatalogError> {
        if self.models.is_empty() {
            return Err(LocalModelCatalogError::InvalidRecord("models".into()));
        }
        let llama = self
            .llama_cpp
            .map(LlamaCppDocument::validated)
            .transpose()?;
        let mut ids = BTreeSet::new();
        let mut records = Vec::new();
        for model in self.models {
            if !ids.insert(model.id.clone()) {
                return Err(LocalModelCatalogError::Duplicate(model.id));
            }
            if let Some(record) = model.record(llama.as_ref(), target, &self.templates)? {
                records.push(record);
            }
        }
        Ok(records)
    }
}

impl ModelDocument {
    fn record(
        self,
        llama: Option<&LlamaCppDocument>,
        target: Option<&str>,
        templates: &BTreeMap<String, String>,
    ) -> Result<Option<LocalModelRecord>, LocalModelCatalogError> {
        let invalid = || LocalModelCatalogError::InvalidRecord(self.id.clone());
        let size_bytes = self.validated_size().ok_or_else(invalid)?;
        let chat_template = self
            .chat_template
            .as_ref()
            .map(|reference| template(reference, templates))
            .transpose()
            .map_err(|()| LocalModelCatalogError::TemplateMismatch(self.id.clone()))?;
        let runtime = match self.requires_llama_build {
            Some(build)
                if build > crate::local_model_catalog::llama_runtime::PACKAGED_LLAMA_BUILD =>
            {
                let llama = llama
                    .filter(|llama| llama.build >= build)
                    .ok_or_else(invalid)?;
                match target.and_then(|target| llama.release_for(target)) {
                    Some(release) => Some(release),
                    None => return Ok(None),
                }
            }
            _ => None,
        };
        Ok(Some(LocalModelRecord {
            sha256: self.files[0].sha256.clone(),
            id: self.id,
            label: self.label,
            provider_model_id: self.provider_model_id,
            size_bytes,
            context_tokens: self.context_tokens,
            memory: ModelMemory {
                minimum_bytes: self.min_memory_bytes,
                recommended_bytes: self.recommended_memory_bytes,
            },
            info: self.info,
            agent_profile: self.agent_profile,
            chat_template,
            reasoning_efforts: self.reasoning_efforts,
            llama_runtime: runtime,
            source: LocalModelSource::Curated { files: self.files },
        }))
    }

    fn validated_size(&self) -> Option<u64> {
        let mut filenames = BTreeSet::new();
        let size = self.files.iter().try_fold(0_u64, |total, file| {
            (valid_file(file) && filenames.insert(file.local_filename.as_str()))
                .then(|| total.checked_add(file.size_bytes))
                .flatten()
        })?;
        let valid = identifier(&self.id)
            && identifier(&self.provider_model_id)
            && !self.label.trim().is_empty()
            && self.label.len() <= 160
            && (1..=MAX_FILES).contains(&self.files.len())
            && (4_096..=131_072).contains(&self.context_tokens)
            && self.min_memory_bytes > size
            && self.recommended_memory_bytes >= self.min_memory_bytes
            && self
                .info
                .as_deref()
                .is_none_or(|info| !info.trim().is_empty() && info.len() <= MAX_INFO_BYTES)
            && self.reasoning_efforts.as_ref().is_none_or(|efforts| {
                [&efforts.high, &efforts.xhigh, &efforts.max, &efforts.ultra]
                    .into_iter()
                    .all(|level| {
                        (1..=16).contains(&level.len())
                            && level.bytes().all(|byte| byte.is_ascii_lowercase())
                    })
            });
        valid.then_some(size)
    }
}

fn template(
    reference: &TemplateReference,
    templates: &BTreeMap<String, String>,
) -> Result<ChatTemplate, ()> {
    let name_is_safe = !reference.file.is_empty()
        && reference.file.len() <= 160
        && !reference.file.contains(['/', '\\'])
        && Path::new(&reference.file)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jinja"));
    let contents = templates
        .get(&reference.file)
        .map(String::as_str)
        .or_else(|| shipped_template(&reference.file))
        .filter(|_| name_is_safe)
        .ok_or(())?;
    (hex::encode(Sha256::digest(contents.as_bytes())) == reference.sha256)
        .then(|| ChatTemplate {
            file: reference.file.clone(),
            contents: contents.to_owned(),
        })
        .ok_or(())
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_file(file: &CuratedFile) -> bool {
    file.size_bytes > 0
        && sha256(&file.sha256)
        && Path::new(&file.local_filename)
            .extension()
            .is_some_and(|extension| extension == "gguf")
        && file.local_filename.len() <= 160
        && !file.local_filename.contains(['/', '\\'])
        && !file.local_filename.starts_with('.')
        && is_pinned_huggingface_gguf(&file.huggingface_url)
}

pub(crate) fn sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn is_pinned_huggingface_gguf(url: &str) -> bool {
    let Some((repository, revision_and_file)) = url
        .strip_prefix("https://huggingface.co/")
        .and_then(|path| path.split_once("/resolve/"))
    else {
        return false;
    };
    let Some((revision, filename)) = revision_and_file.split_once('/') else {
        return false;
    };
    !repository.is_empty()
        && revision.len() == 40
        && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        && Path::new(filename)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
        && !filename.contains(['/', '?', '#'])
}
