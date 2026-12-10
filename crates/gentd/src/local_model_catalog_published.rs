use std::{collections::BTreeMap, io::Write, path::PathBuf};

use ed25519_dalek::VerifyingKey;
use serde::Deserialize;

use super::{LocalModelCatalog, LocalModelCatalogError};
use crate::{
    local_model_provisioning::LocalModelProvisioner,
    standalone_authority_release::{
        published::{FetchFailure, fetch_bounded},
        root_signature::{self, RootSignatureError},
    },
};

pub(crate) const PUBLISHED_CATALOG_URL: &str = "https://github.com/gent-ar/gent-cli/releases/download/local-model-catalog/local-model-catalog.json";
const MAX_BYTES: u64 = 1_048_576;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PublishedCatalogOutcome {
    Applied { revision: u64 },
    Current,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PublishedCatalogError {
    #[error("published local model catalog could not be fetched: {0}")]
    Fetch(String),
    #[error("published local model catalog exceeds the bounded size")]
    TooLarge,
    #[error("published local model catalog is not a signed catalog document")]
    Malformed,
    #[error("published local model catalog was refused: {0}")]
    Signature(#[from] RootSignatureError),
    #[error("published local model catalog was refused: {0}")]
    Invalid(#[from] LocalModelCatalogError),
    #[error(
        "published local model catalog revision {offered} is older than active revision {active}"
    )]
    Replayed { offered: u64, active: u64 },
    #[error("published local model catalog could not be stored: {0}")]
    Store(std::io::Error),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedCatalog {
    key_id: String,
    payload: serde_json::Value,
    signature_hex: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PublishedLocalModelCatalog {
    url: String,
    root_keys: BTreeMap<String, VerifyingKey>,
    provisioner: LocalModelProvisioner,
}

pub(crate) fn verify(
    document: &[u8],
    root_keys: &BTreeMap<String, VerifyingKey>,
) -> Result<LocalModelCatalog, PublishedCatalogError> {
    let signed = serde_json::from_slice::<SignedCatalog>(document)
        .map_err(|_| PublishedCatalogError::Malformed)?;
    root_signature::verify(
        root_keys,
        &signed.key_id,
        &signed.payload,
        &signed.signature_hex,
    )?;
    Ok(LocalModelCatalog::from_value(signed.payload)?)
}

impl PublishedLocalModelCatalog {
    pub(crate) fn new(
        url: impl Into<String>,
        root_keys: BTreeMap<String, VerifyingKey>,
        provisioner: LocalModelProvisioner,
    ) -> Self {
        Self {
            url: url.into(),
            root_keys,
            provisioner,
        }
    }

    pub(crate) fn adopt_stored(&self) {
        let Ok(document) = std::fs::read(self.stored()) else {
            return;
        };
        match verify(&document, &self.root_keys) {
            Ok(catalog) if catalog.revision() > self.provisioner.catalogue().revision() => {
                self.provisioner.replace_catalogue(catalog);
            }
            Ok(_) => {}
            Err(error) => eprintln!("gentd kept its packaged local model catalog: {error}"),
        }
    }

    pub(crate) fn accept(
        &self,
        document: &[u8],
    ) -> Result<PublishedCatalogOutcome, PublishedCatalogError> {
        let catalog = verify(document, &self.root_keys)?;
        let (offered, active) = (catalog.revision(), self.provisioner.catalogue().revision());
        if offered == active {
            return Ok(PublishedCatalogOutcome::Current);
        }
        if offered < active {
            return Err(PublishedCatalogError::Replayed { offered, active });
        }
        let stored = self.stored();
        let directory = stored.parent().unwrap_or(&stored);
        std::fs::create_dir_all(directory).map_err(PublishedCatalogError::Store)?;
        let mut staged =
            tempfile::NamedTempFile::new_in(directory).map_err(PublishedCatalogError::Store)?;
        staged
            .write_all(document)
            .map_err(PublishedCatalogError::Store)?;
        staged
            .persist(&stored)
            .map_err(|error| PublishedCatalogError::Store(error.error))?;
        self.provisioner.replace_catalogue(catalog);
        Ok(PublishedCatalogOutcome::Applied { revision: offered })
    }

    pub(crate) fn update(&self) -> Result<PublishedCatalogOutcome, PublishedCatalogError> {
        let document = fetch_bounded(&self.url, MAX_BYTES).map_err(|failure| match failure {
            FetchFailure::Transport(error) => PublishedCatalogError::Fetch(error),
            FetchFailure::TooLarge => PublishedCatalogError::TooLarge,
        })?;
        self.accept(&document)
    }

    pub(crate) fn update_in_background(&self) {
        let published = self.clone();
        std::thread::spawn(move || match published.update() {
            Ok(PublishedCatalogOutcome::Applied { revision }) => {
                eprintln!("gentd applied published local model catalog revision {revision}");
            }
            Ok(PublishedCatalogOutcome::Current) => {}
            Err(error) => eprintln!("gentd kept its current local model catalog: {error}"),
        });
    }

    fn stored(&self) -> PathBuf {
        self.provisioner
            .data_dir()
            .join("local-model-catalog")
            .join("published.json")
    }
}

#[cfg(test)]
#[path = "local_model_catalog_published_tests.rs"]
mod tests;
