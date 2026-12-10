use crate::{
    local_model_catalog::{LocalModelCatalog, LocalModelRecord, LocalModelSource},
    local_model_integrity::matches_verified_sha256,
};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

#[path = "local_model_gguf.rs"]
pub(crate) mod gguf;
#[path = "local_model_plan.rs"]
mod plan;
#[path = "local_model_user_file.rs"]
pub(crate) mod user_file;
#[path = "local_model_user_registry.rs"]
pub(crate) mod user_registry;

pub(crate) use plan::{LocalModelDownloadPlan, PlannedFile};
pub(crate) use user_registry::UserModelError;

#[derive(Clone, Debug)]
pub(crate) struct LocalModelProvisioner {
    data_dir: PathBuf,
    catalog: Arc<RwLock<LocalModelCatalog>>,
    user_models: user_registry::UserModelRegistry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModelInstallState {
    NotInstalled,
    Downloading {
        downloaded_bytes: u64,
    },
    Ready {
        path: PathBuf,
        llama_server: Option<PathBuf>,
    },
    Missing,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum LocalModelProvisioningError {
    #[error("unknown curated local model `{0}`")]
    UnknownModel(String),
    #[error("curated local model `{0}` has an unsafe storage path")]
    UnsafeStoragePath(String),
    #[error("local model file `{0}` is not a regular file")]
    NotRegularFile(PathBuf),
    #[error("local model file `{path}` is {actual_bytes} bytes but expected {expected_bytes}")]
    UnexpectedFileSize {
        path: PathBuf,
        actual_bytes: u64,
        expected_bytes: u64,
    },
    #[error("local model file `{path}` does not match the curated SHA-256")]
    UnexpectedFileDigest { path: PathBuf },
    #[error("the file for local model `{0}` is missing or changed since it was added")]
    ModelFileMissing(String),
    #[error("could not inspect local model storage: {0}")]
    Io(String),
}

enum FileState {
    Absent,
    Partial(u64),
    Complete,
}

impl LocalModelProvisioner {
    #[must_use]
    pub(crate) fn new(data_dir: impl Into<PathBuf>, catalog: LocalModelCatalog) -> Self {
        let data_dir = data_dir.into();
        Self {
            user_models: user_registry::UserModelRegistry::open(&data_dir),
            data_dir,
            catalog: Arc::new(RwLock::new(catalog)),
        }
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn plan(
        &self,
        model_id: &str,
    ) -> Result<LocalModelDownloadPlan, LocalModelProvisioningError> {
        let model = self
            .catalogue()
            .model(model_id)
            .cloned()
            .ok_or_else(|| LocalModelProvisioningError::UnknownModel(model_id.to_owned()))?;
        LocalModelDownloadPlan::for_model(&self.data_dir, &model)
    }

    pub(crate) fn ensure_storage(
        &self,
        plan: &LocalModelDownloadPlan,
    ) -> Result<(), LocalModelProvisioningError> {
        if self.plan(&plan.model_id)? != *plan {
            return Err(LocalModelProvisioningError::UnsafeStoragePath(
                plan.model_id.clone(),
            ));
        }
        plan.downloads()
            .filter_map(|file| file.destination.parent())
            .try_for_each(|directory| {
                fs::create_dir_all(directory).map_err(|error| io_error(&error))
            })
    }

    pub(crate) fn state(
        &self,
        model_id: &str,
    ) -> Result<ModelInstallState, LocalModelProvisioningError> {
        let model = self.model(model_id)?;
        if let LocalModelSource::UserFile {
            path,
            modified_unix_nanos,
        } = model.source
        {
            return Ok(
                if user_file::identity(&path) == Some((model.size_bytes, modified_unix_nanos)) {
                    ModelInstallState::Ready {
                        path,
                        llama_server: None,
                    }
                } else {
                    ModelInstallState::Missing
                },
            );
        }
        let plan = self.plan(model_id)?;
        let runtime_installed = plan
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.server.is_file());
        let mut received = 0;
        let mut complete = runtime_installed;
        for file in &plan.files {
            match file_state(file)? {
                FileState::Complete => received += file.expected_bytes,
                FileState::Partial(bytes) => {
                    received += bytes;
                    complete = false;
                }
                FileState::Absent => complete = false,
            }
        }
        if complete {
            return Ok(ModelInstallState::Ready {
                path: plan.primary().destination.clone(),
                llama_server: plan.runtime.map(|runtime| runtime.server),
            });
        }
        for archive in plan.runtime.iter().flat_map(|runtime| &runtime.archives) {
            received += match file_state(archive)? {
                _ if runtime_installed => archive.expected_bytes,
                FileState::Complete => archive.expected_bytes,
                FileState::Partial(bytes) => bytes,
                FileState::Absent => 0,
            };
        }
        Ok(if received == 0 {
            ModelInstallState::NotInstalled
        } else {
            ModelInstallState::Downloading {
                downloaded_bytes: received,
            }
        })
    }

    pub(crate) fn model(
        &self,
        model_id: &str,
    ) -> Result<LocalModelRecord, LocalModelProvisioningError> {
        self.catalogue()
            .model(model_id)
            .cloned()
            .or_else(|| {
                self.user_entries()
                    .into_iter()
                    .find(|entry| entry.id == model_id)
                    .map(|entry| entry.record())
            })
            .ok_or_else(|| LocalModelProvisioningError::UnknownModel(model_id.to_owned()))
    }

    #[must_use]
    pub(crate) fn models(&self) -> Vec<LocalModelRecord> {
        let mut models = self.catalogue().models().to_vec();
        models.extend(
            self.user_entries()
                .iter()
                .map(user_registry::UserModelEntry::record),
        );
        models
    }

    #[must_use]
    pub(crate) fn catalogue(&self) -> LocalModelCatalog {
        self.catalog
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn replace_catalogue(&self, catalog: LocalModelCatalog) {
        *self.catalog.write().unwrap_or_else(PoisonError::into_inner) = catalog;
    }

    pub(crate) fn download_bytes(&self, model: &LocalModelRecord) -> u64 {
        let Ok(plan) = LocalModelDownloadPlan::for_model(&self.data_dir, model) else {
            return 0;
        };
        let present = |file: &PlannedFile| {
            regular_file_size(&file.destination).ok().flatten() == Some(file.expected_bytes)
        };
        let runtime = plan
            .runtime
            .as_ref()
            .filter(|runtime| !runtime.server.is_file())
            .map_or(0, |runtime| {
                runtime
                    .archives
                    .iter()
                    .map(|file| file.expected_bytes)
                    .sum()
            });
        plan.files
            .iter()
            .filter(|file| !present(file))
            .map(|file| file.expected_bytes)
            .sum::<u64>()
            + runtime
    }

    fn user_entries(&self) -> Vec<user_registry::UserModelEntry> {
        self.user_models.entries().unwrap_or_else(|error| {
            eprintln!("gentd ignored user local models: {error}");
            Vec::new()
        })
    }
}

fn file_state(file: &PlannedFile) -> Result<FileState, LocalModelProvisioningError> {
    if let Some(size) = regular_file_size(&file.destination)? {
        if size != file.expected_bytes {
            return Err(LocalModelProvisioningError::UnexpectedFileSize {
                path: file.destination.clone(),
                actual_bytes: size,
                expected_bytes: file.expected_bytes,
            });
        }
        if !matches_verified_sha256(&file.destination, &file.expected_sha256)
            .map_err(|error| io_error(&error))?
        {
            return Err(LocalModelProvisioningError::UnexpectedFileDigest {
                path: file.destination.clone(),
            });
        }
        return Ok(FileState::Complete);
    }
    match regular_file_size(&file.partial_destination)? {
        Some(bytes) if bytes <= file.expected_bytes => Ok(FileState::Partial(bytes)),
        Some(actual_bytes) => Err(LocalModelProvisioningError::UnexpectedFileSize {
            path: file.partial_destination.clone(),
            actual_bytes,
            expected_bytes: file.expected_bytes,
        }),
        None => Ok(FileState::Absent),
    }
}

fn single_normal_component(value: &str) -> bool {
    matches!(
        Path::new(value).components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    )
}

fn regular_file_size(path: &Path) -> Result<Option<u64>, LocalModelProvisioningError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => Err(
            LocalModelProvisioningError::NotRegularFile(path.to_path_buf()),
        ),
        Ok(metadata) => Ok(Some(metadata.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(&error)),
    }
}

fn io_error(error: &std::io::Error) -> LocalModelProvisioningError {
    LocalModelProvisioningError::Io(error.to_string())
}

#[cfg(test)]
#[path = "local_model_provisioning_tests.rs"]
mod tests;
