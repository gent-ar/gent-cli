use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::local_model_catalog::LocalModelCatalogError;

pub(crate) const PACKAGED_LLAMA_BUILD: u32 = 10_545;
const RELEASE_PREFIX: &str = "https://github.com/ggml-org/llama.cpp/releases/download/";
const MAX_ARCHIVES: usize = 4;
const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LlamaCppDocument {
    pub(crate) build: u32,
    targets: BTreeMap<String, Vec<RuntimeArchive>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuntimeArchive {
    pub(crate) url: String,
    pub(crate) sha256: String,
    pub(crate) size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LlamaRuntimeRelease {
    pub(crate) build: u32,
    pub(crate) archives: Vec<RuntimeArchive>,
}

impl LlamaCppDocument {
    pub(crate) fn validated(self) -> Result<Self, LocalModelCatalogError> {
        let prefix = format!("{RELEASE_PREFIX}b{}/", self.build);
        let valid = self.build > 0
            && !self.targets.is_empty()
            && self.targets.values().all(|archives| {
                let mut names = BTreeSet::new();
                (1..=MAX_ARCHIVES).contains(&archives.len())
                    && archives.iter().all(|archive| {
                        archive
                            .url
                            .strip_prefix(&prefix)
                            .is_some_and(|name| safe_archive_name(name) && names.insert(name))
                            && crate::local_model_catalog::document_sha256(&archive.sha256)
                            && (1..=MAX_ARCHIVE_BYTES).contains(&archive.size_bytes)
                    })
            });
        valid
            .then_some(self)
            .ok_or(LocalModelCatalogError::InvalidLlamaRelease)
    }

    pub(crate) fn release_for(&self, target: &str) -> Option<LlamaRuntimeRelease> {
        self.targets
            .get(target)
            .map(|archives| LlamaRuntimeRelease {
                build: self.build,
                archives: archives.clone(),
            })
    }
}

impl LlamaRuntimeRelease {
    pub(crate) fn directory(&self, data_dir: &Path) -> PathBuf {
        let identity = self
            .archives
            .iter()
            .fold(Sha256::new(), |digest, archive| {
                digest.chain_update(archive.sha256.as_bytes())
            })
            .finalize();
        data_dir
            .join("llama-cpp")
            .join(format!("b{}-{}", self.build, &hex::encode(identity)[..12]))
    }

    pub(crate) fn server_executable(&self, data_dir: &Path) -> PathBuf {
        self.directory(data_dir)
            .join(crate::packaged_claurst_runtime::llama_server_name())
    }
}

impl RuntimeArchive {
    pub(crate) fn file_name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or_default()
    }
}

const ARCHIVE_SUFFIXES: [&str; 2] = [".zip", ".tar.gz"];

fn safe_archive_name(name: &str) -> bool {
    name.len() <= 160
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        && ARCHIVE_SUFFIXES
            .iter()
            .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
}

pub(crate) const fn current_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-gnu")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("x86_64-pc-windows-msvc")
    } else {
        None
    }
}

#[path = "local_model_llama_install.rs"]
pub(crate) mod install;

#[cfg(test)]
#[path = "local_model_llama_runtime_tests.rs"]
mod tests;
