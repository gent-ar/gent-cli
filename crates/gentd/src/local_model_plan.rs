use std::path::{Component, Path, PathBuf};

use super::LocalModelProvisioningError;
use crate::local_model_catalog::{
    LocalModelRecord,
    llama_runtime::{LlamaRuntimeRelease, install::sibling},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalModelDownloadPlan {
    pub(crate) model_id: String,
    pub(crate) expected_bytes: u64,
    pub(crate) model_bytes: u64,
    pub(crate) files: Vec<PlannedFile>,
    pub(crate) runtime: Option<PlannedRuntime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedFile {
    pub(crate) source_url: String,
    pub(crate) expected_bytes: u64,
    pub(crate) expected_sha256: String,
    pub(crate) destination: PathBuf,
    pub(crate) partial_destination: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedRuntime {
    pub(crate) archives: Vec<PlannedFile>,
    pub(crate) directory: PathBuf,
    pub(crate) server: PathBuf,
}

impl LocalModelDownloadPlan {
    pub(super) fn for_model(
        data_dir: &Path,
        model: &LocalModelRecord,
    ) -> Result<Self, LocalModelProvisioningError> {
        let unsafe_path = || LocalModelProvisioningError::UnsafeStoragePath(model.id.clone());
        let curated = model
            .curated()
            .ok_or_else(|| LocalModelProvisioningError::UnknownModel(model.id.clone()))?;
        if !single_normal_component(&model.id) {
            return Err(unsafe_path());
        }
        let directory = data_dir.join("models").join(&model.id);
        let files = curated
            .iter()
            .map(|file| {
                planned(
                    &directory,
                    &file.local_filename,
                    &file.huggingface_url,
                    file.size_bytes,
                    &file.sha256,
                )
                .ok_or_else(unsafe_path)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let runtime = model
            .llama_runtime
            .as_ref()
            .map(|release| runtime(data_dir, release).ok_or_else(unsafe_path))
            .transpose()?;
        let model_bytes = files.iter().map(|file| file.expected_bytes).sum::<u64>();
        let mut plan = Self {
            model_id: model.id.clone(),
            expected_bytes: 0,
            model_bytes,
            files,
            runtime,
        };
        plan.expected_bytes = plan.downloads().map(|file| file.expected_bytes).sum();
        Ok(plan)
    }

    pub(crate) fn downloads(&self) -> impl Iterator<Item = &PlannedFile> {
        self.files.iter().chain(
            self.runtime
                .iter()
                .flat_map(|runtime| runtime.archives.iter()),
        )
    }

    pub(crate) fn primary(&self) -> &PlannedFile {
        &self.files[0]
    }
}

fn runtime(data_dir: &Path, release: &LlamaRuntimeRelease) -> Option<PlannedRuntime> {
    let directory = release.directory(data_dir);
    let downloads = sibling(&directory, ".download");
    let archives = release
        .archives
        .iter()
        .map(|archive| {
            planned(
                &downloads,
                archive.file_name(),
                &archive.url,
                archive.size_bytes,
                &archive.sha256,
            )
        })
        .collect::<Option<Vec<_>>>()?;
    Some(PlannedRuntime {
        archives,
        server: release.server_executable(data_dir),
        directory,
    })
}

fn planned(
    directory: &Path,
    name: &str,
    source_url: &str,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Option<PlannedFile> {
    single_normal_component(name).then(|| PlannedFile {
        source_url: source_url.to_owned(),
        expected_bytes,
        expected_sha256: expected_sha256.to_owned(),
        destination: directory.join(name),
        partial_destination: directory.join(format!("{name}.part")),
    })
}

fn single_normal_component(value: &str) -> bool {
    matches!(
        Path::new(value).components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    )
}
