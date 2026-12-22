use std::{ffi::OsStr, path::Path, process::Command, sync::Arc};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderHome {
    Default,
    Account(Arc<Path>),
}

const CLAUDE_OVERRIDE_PREFIXES: [&str; 4] = [
    "ANTHROPIC_",
    "CLAUDE_CODE_USE_",
    "CLAUDE_CODE_OAUTH_",
    "CLAUDE_CODE_HOST_",
];

const CLAUDE_OVERRIDES: [&str; 14] = [
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
    "CLAUDE_CODE_GATEWAY_TOKEN_FILE_DESCRIPTOR",
    "CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR",
    "CLAUDE_CODE_SESSION_ACCESS_TOKEN",
    "CLAUDE_CODE_SESSION_IDENTITY_TOKEN",
    "CLAUDE_CODE_SESSIONS_OAUTH_TOKEN",
    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
    "CLAUDE_CODE_ACCOUNT_UUID",
    "CLAUDE_CODE_ORGANIZATION_UUID",
    "CLAUDE_CODE_USER_EMAIL",
    "CLAUDE_CODE_FEDERATION_CACHE_DIR",
];

const CODEX_OVERRIDE_PREFIXES: [&str; 2] = ["OPENAI_", "CODEX_AGENT_IDENTITY"];

const CODEX_OVERRIDES: [&str; 8] = [
    "CODEX_APP_SERVER_LOGIN_CLIENT_ID",
    "CODEX_AUTHAPI_BASE_URL",
    "CODEX_REFRESH_TOKEN_URL_OVERRIDE",
    "CODEX_REVOKE_TOKEN_URL_OVERRIDE",
    "CODEX_HOME",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "CODEX_SQLITE_HOME",
];

impl ProviderHome {
    #[must_use]
    pub fn directory(&self) -> Option<&Path> {
        match self {
            Self::Default => None,
            Self::Account(home) => Some(home),
        }
    }

    pub fn apply(&self, command: &mut Command, provider: &str) {
        self.apply_over(command, provider, std::env::vars_os().map(|(name, _)| name));
    }

    fn apply_over(
        &self,
        command: &mut Command,
        provider: &str,
        inherited: impl Iterator<Item = std::ffi::OsString>,
    ) {
        let Self::Account(home) = self else {
            return;
        };
        for name in inherited.filter(|name| overrides_account(provider, name)) {
            command.env_remove(name);
        }
        command.envs(Self::variables(provider, home));
    }

    fn variables(provider: &str, home: &Path) -> Vec<(&'static str, std::path::PathBuf)> {
        match provider {
            "claude" => vec![
                ("CLAUDE_CONFIG_DIR", home.to_path_buf()),
                ("ANTHROPIC_CONFIG_DIR", home.join("anthropic")),
            ],
            "codex" => vec![("CODEX_HOME", home.to_path_buf())],
            _ => Vec::new(),
        }
    }
}

#[must_use]
pub fn overrides_account(provider: &str, name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    let (prefixes, names): (&[&str], &[&str]) = match provider {
        "claude" => (&CLAUDE_OVERRIDE_PREFIXES, &CLAUDE_OVERRIDES),
        "codex" => (&CODEX_OVERRIDE_PREFIXES, &CODEX_OVERRIDES),
        _ => return false,
    };
    prefixes.iter().any(|prefix| name.starts_with(prefix)) || names.contains(&name.as_str())
}

#[cfg(test)]
#[path = "provider_home_tests.rs"]
mod tests;
