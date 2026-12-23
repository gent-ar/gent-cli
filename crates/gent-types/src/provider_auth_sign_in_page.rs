use crate::{ProviderAuthContractError, ProviderAuthProvider};
use serde::{Deserialize, Serialize};
use std::fmt;

const MAX_URL_BYTES: usize = 2048;
const MAX_CODE_BYTES: usize = 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderAuthSignInPage {
    pub url: String,
    pub accepts_code: bool,
}

impl ProviderAuthSignInPage {
    pub fn new(
        provider: ProviderAuthProvider,
        url: &str,
    ) -> Result<Self, ProviderAuthContractError> {
        let page = Self {
            url: url.into(),
            accepts_code: provider.accepts_sign_in_code(),
        };
        page.validate(provider)?;
        Ok(page)
    }

    pub fn validate(
        &self,
        provider: ProviderAuthProvider,
    ) -> Result<(), ProviderAuthContractError> {
        let authority = self
            .url
            .strip_prefix("https://")
            .and_then(|rest| rest.split(['/', '?', '#', '\\']).next())
            .unwrap_or_default();
        (self.url.len() <= MAX_URL_BYTES
            && self.url.bytes().all(|byte| byte.is_ascii_graphic())
            && provider.owns_sign_in_host(authority)
            && self.accepts_code == provider.accepts_sign_in_code())
        .then_some(())
        .ok_or(ProviderAuthContractError::InvalidIdentifier)
    }
}

impl fmt::Debug for ProviderAuthSignInPage {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("ProviderAuthSignInPage([REDACTED])")
    }
}

impl ProviderAuthProvider {
    #[must_use]
    pub const fn accepts_sign_in_code(self) -> bool {
        matches!(self, Self::Claude)
    }

    fn owns_sign_in_host(self, host: &str) -> bool {
        match self {
            Self::Claude => ["claude.ai", "claude.com", "console.anthropic.com"]
                .iter()
                .any(|owned| {
                    host.strip_suffix(owned)
                        .is_some_and(|sub| sub.is_empty() || is_subdomain(sub))
                }),
            Self::Codex => ["auth.openai.com", "chatgpt.com", "openai.com"].contains(&host),
        }
    }
}

fn is_subdomain(prefix: &str) -> bool {
    prefix.strip_suffix('.').is_some_and(|labels| {
        labels.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    })
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ProviderAuthSignInCode(String);

impl ProviderAuthSignInCode {
    #[must_use]
    pub const fn new(code: String) -> Self {
        Self(code)
    }

    pub fn validate(&self) -> Result<(), ProviderAuthContractError> {
        let code = self.0.trim();
        (!code.is_empty()
            && code.len() <= MAX_CODE_BYTES
            && !code.chars().any(|c| c.is_control() || c.is_whitespace()))
        .then_some(())
        .ok_or(ProviderAuthContractError::InvalidIdentifier)
    }

    #[must_use]
    pub fn input_line(&self) -> Vec<u8> {
        format!("{}\n", self.0.trim()).into_bytes()
    }
}

impl fmt::Debug for ProviderAuthSignInCode {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("ProviderAuthSignInCode([REDACTED])")
    }
}

#[cfg(test)]
#[path = "provider_auth_sign_in_page_tests.rs"]
mod tests;
