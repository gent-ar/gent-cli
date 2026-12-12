use std::{fs, path::PathBuf};

use super::{
    ModelDownloadError, ModelDownloadProgress, ModelDownloadTransport, download_file, io_error,
};
use crate::{
    local_model_catalog::llama_runtime::install,
    local_model_integrity::matches_verified_sha256,
    local_model_provisioning::{LocalModelDownloadPlan, PlannedFile},
};

pub(crate) async fn download_model(
    plan: &LocalModelDownloadPlan,
    transport: &dyn ModelDownloadTransport,
    mut report: impl FnMut(ModelDownloadProgress),
) -> Result<PathBuf, ModelDownloadError> {
    let runtime_installed = plan
        .runtime
        .as_ref()
        .is_none_or(|runtime| runtime.server.is_file());
    let mut offset = 0;
    for (index, file) in plan.downloads().enumerate() {
        let archive = index >= plan.files.len();
        if (!archive || !runtime_installed) && !completed(file)? {
            download_file(file, transport, |event| {
                if let Some(event) = shifted(event, offset, plan.expected_bytes) {
                    report(event);
                }
            })
            .await?;
        }
        offset += file.expected_bytes;
    }
    if let Some(runtime) = plan.runtime.as_ref().filter(|_| !runtime_installed) {
        let archives = runtime
            .archives
            .iter()
            .map(|archive| archive.destination.clone())
            .collect::<Vec<_>>();
        let directory = runtime.directory.clone();
        let installing = archives.clone();
        let installed =
            tokio::task::spawn_blocking(move || install::install(&installing, &directory)).await;
        if let Some(downloads) = archives.first().and_then(|archive| archive.parent()) {
            let _ = fs::remove_dir_all(downloads);
        }
        installed
            .map_err(|error| ModelDownloadError::Runtime(error.to_string()))?
            .map_err(|error| ModelDownloadError::Runtime(error.to_string()))?;
    }
    let primary = plan.primary().destination.clone();
    report(ModelDownloadProgress::Complete {
        path: primary.clone(),
        total_bytes: plan.expected_bytes,
    });
    Ok(primary)
}

fn completed(file: &PlannedFile) -> Result<bool, ModelDownloadError> {
    match fs::symlink_metadata(&file.destination) {
        Ok(metadata) if metadata.is_file() && metadata.len() == file.expected_bytes => {
            matches_verified_sha256(&file.destination, &file.expected_sha256).map_err(io_error)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(error)),
    }
}

fn shifted(
    event: ModelDownloadProgress,
    offset: u64,
    total_bytes: u64,
) -> Option<ModelDownloadProgress> {
    match event {
        ModelDownloadProgress::Started {
            downloaded_bytes, ..
        } => Some(ModelDownloadProgress::Started {
            downloaded_bytes: offset + downloaded_bytes,
            total_bytes,
        }),
        ModelDownloadProgress::Advanced {
            downloaded_bytes, ..
        } => Some(ModelDownloadProgress::Advanced {
            downloaded_bytes: offset + downloaded_bytes,
            total_bytes,
        }),
        ModelDownloadProgress::Complete { .. } => None,
    }
}

#[cfg(test)]
#[path = "local_model_download_set_tests.rs"]
mod tests;
