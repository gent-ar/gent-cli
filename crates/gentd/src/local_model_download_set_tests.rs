use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::download_model;
use crate::{
    local_model_catalog::{LocalModelCatalog, llama_runtime::current_target},
    local_model_download::{
        DownloadRequest, ModelDownloadError, ModelDownloadProgress, ModelDownloadResponse,
        ModelDownloadTransport,
    },
    local_model_provisioning::{LocalModelProvisioner, ModelInstallState},
    packaged_claurst_runtime::llama_server_name,
};

const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const ARCHIVE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13146/llama.zip";

#[derive(Debug, Default)]
struct Served {
    bodies: BTreeMap<String, Vec<u8>>,
    requested: Mutex<Vec<String>>,
}

#[derive(Debug)]
struct Body(Option<Vec<u8>>);

#[async_trait]
impl ModelDownloadTransport for Arc<Served> {
    async fn get(
        &self,
        request: DownloadRequest,
    ) -> Result<Box<dyn ModelDownloadResponse>, ModelDownloadError> {
        self.requested.lock().unwrap().push(request.url.clone());
        Ok(Box::new(Body(self.bodies.get(&request.url).cloned())))
    }
}

#[async_trait]
impl ModelDownloadResponse for Body {
    fn status(&self) -> u16 {
        200
    }

    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, ModelDownloadError> {
        Ok(self.0.take())
    }
}

fn shard(name: &str) -> String {
    format!("https://huggingface.co/gent/split/resolve/{REVISION}/{name}")
}

fn server_archive() -> Vec<u8> {
    archive_with(&format!("bin/{}", llama_server_name()))
}

fn archive_with(member: &str) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(member, zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"llama-server").unwrap();
    writer.finish().unwrap().into_inner()
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn fixture() -> (tempfile::TempDir, LocalModelProvisioner, Arc<Served>) {
    fixture_with(server_archive())
}

fn fixture_with(archive: Vec<u8>) -> (tempfile::TempDir, LocalModelProvisioner, Arc<Served>) {
    let shards = [
        ("m-00001-of-00002.gguf", b"first".to_vec()),
        ("m-00002-of-00002.gguf", b"second!".to_vec()),
    ];
    let catalog = LocalModelCatalog::from_value(json!({
        "revision": 2,
        "llama_cpp": {"build": 13_146, "targets": {current_target().unwrap(): [
            {"url": ARCHIVE, "sha256": sha(&archive), "size_bytes": archive.len()}
        ]}},
        "models": [{
            "id": "split", "label": "Split", "provider_model_id": "split",
            "files": shards.iter().map(|(name, body)| json!({
                "huggingface_url": shard(name), "local_filename": name,
                "size_bytes": body.len(), "sha256": sha(body)
            })).collect::<Vec<_>>(),
            "context_tokens": 8192, "min_memory_bytes": 4096, "recommended_memory_bytes": 8192,
            "agent_profile": "full", "requires_llama_build": 13_000
        }]
    }))
    .unwrap();
    let mut bodies = shards
        .into_iter()
        .map(|(name, body)| (shard(name), body))
        .collect::<BTreeMap<_, _>>();
    bodies.insert(ARCHIVE.to_owned(), archive);
    let directory = tempfile::tempdir().unwrap();
    let provisioner = LocalModelProvisioner::new(directory.path(), catalog);
    let served = Arc::new(Served {
        bodies,
        ..Served::default()
    });
    (directory, provisioner, served)
}

#[tokio::test]
async fn a_split_model_downloads_every_shard_and_installs_the_llama_build_it_needs() {
    let (_directory, provisioner, served) = fixture();
    let model = provisioner.model("split").unwrap();
    let plan = provisioner.plan("split").unwrap();
    assert_eq!(provisioner.download_bytes(&model), plan.expected_bytes);
    provisioner.ensure_storage(&plan).unwrap();
    let mut events = Vec::new();
    let path = download_model(&plan, &served, |event| events.push(event))
        .await
        .unwrap();
    assert_eq!(path, plan.primary().destination);
    assert_eq!(served.requested.lock().unwrap().len(), 3);
    assert_eq!(
        events.last(),
        Some(&ModelDownloadProgress::Complete {
            path: path.clone(),
            total_bytes: plan.expected_bytes
        })
    );
    let runtime = plan.runtime.as_ref().unwrap();
    assert_eq!(
        provisioner.state("split").unwrap(),
        ModelInstallState::Ready {
            path,
            llama_server: Some(runtime.server.clone())
        }
    );
    assert!(!runtime.archives[0].destination.parent().unwrap().exists());
    assert_eq!(provisioner.download_bytes(&model), 0);

    download_model(&plan, &served, |_| {}).await.unwrap();
    assert_eq!(served.requested.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_failed_runtime_install_leaves_no_downloaded_archive_for_the_retry() {
    let (_directory, provisioner, served) = fixture_with(archive_with("bin/not-the-server"));
    let plan = provisioner.plan("split").unwrap();
    provisioner.ensure_storage(&plan).unwrap();
    assert!(matches!(
        download_model(&plan, &served, |_| {}).await,
        Err(ModelDownloadError::Runtime(_))
    ));
    let runtime = plan.runtime.as_ref().unwrap();
    assert!(!runtime.archives[0].destination.parent().unwrap().exists());
    assert!(!runtime.directory.exists());
}
