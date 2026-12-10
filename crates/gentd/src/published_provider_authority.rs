use std::io::Read;

use crate::{
    ordinary_authority_release::{MAX_BYTES, OrdinaryAuthorityReleaseError},
    standalone_authority_release::StandaloneAuthorityRelease,
};

pub(crate) const PUBLISHED_AUTHORITY_URL: &str = "https://github.com/gent-ar/gent-cli/releases/download/provider-authority/ordinary-authority.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PublishedAuthorityOutcome {
    Staged,
    Current,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PublishedAuthorityError {
    #[error("published provider authority could not be fetched: {0}")]
    Fetch(String),
    #[error("published provider authority exceeds the bounded size")]
    TooLarge,
    #[error("published provider authority was refused: {0}")]
    Refused(#[from] OrdinaryAuthorityReleaseError),
    #[error("published provider authority could not be stored: {0}")]
    Store(std::io::Error),
}

#[derive(Clone, Debug)]
pub(crate) struct PublishedProviderAuthority {
    release: StandaloneAuthorityRelease,
    url: String,
}

impl PublishedProviderAuthority {
    pub(crate) fn new(release: StandaloneAuthorityRelease, url: impl Into<String>) -> Self {
        Self {
            release,
            url: url.into(),
        }
    }

    pub(crate) fn root_keys(
        &self,
    ) -> &std::collections::BTreeMap<String, ed25519_dalek::VerifyingKey> {
        self.release.root_keys()
    }

    pub(crate) fn update(&self) -> Result<PublishedAuthorityOutcome, PublishedAuthorityError> {
        let document = fetch(&self.url)?;
        self.release
            .stage_published(&document, crate::startup::unix_seconds())
    }

    pub(crate) fn update_in_background(&self) {
        let published = self.clone();
        std::thread::spawn(move || {
            if let Err(error) = published.update() {
                eprintln!("gentd kept its current provider authority: {error}");
            }
        });
    }
}

fn fetch(url: &str) -> Result<Vec<u8>, PublishedAuthorityError> {
    fetch_bounded(url, MAX_BYTES).map_err(|failure| match failure {
        FetchFailure::Transport(error) => PublishedAuthorityError::Fetch(error),
        FetchFailure::TooLarge => PublishedAuthorityError::TooLarge,
    })
}

#[derive(Debug)]
pub(crate) enum FetchFailure {
    Transport(String),
    TooLarge,
}

pub(crate) fn fetch_bounded(url: &str, max_bytes: u64) -> Result<Vec<u8>, FetchFailure> {
    let failed = |error: reqwest::Error| FetchFailure::Transport(error.to_string());
    let response = reqwest::blocking::get(url)
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(failed)?;
    let mut document = Vec::new();
    response
        .take(max_bytes + 1)
        .read_to_end(&mut document)
        .map_err(|error| FetchFailure::Transport(error.to_string()))?;
    (document.len() as u64 <= max_bytes)
        .then_some(document)
        .ok_or(FetchFailure::TooLarge)
}

#[cfg(test)]
#[path = "published_provider_authority_tests.rs"]
mod tests;
