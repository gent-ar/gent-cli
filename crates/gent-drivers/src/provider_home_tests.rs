use std::{collections::BTreeMap, ffi::OsString};

use super::*;

const CLAUDE_INHERITED: [&str; 11] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_PROFILE",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
];

const CODEX_INHERITED: [&str; 9] = [
    "CODEX_AGENT_IDENTITY",
    "CODEX_AGENT_IDENTITY_AUTHAPI_BASE_URL",
    "CODEX_AUTHAPI_BASE_URL",
    "CODEX_REFRESH_TOKEN_URL_OVERRIDE",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "OPENAI_API_KEY",
    "OPENAI_IDENTITY_TOKEN_FILE",
    "CODEX_SQLITE_HOME",
];

fn applied(
    home: &ProviderHome,
    provider: &str,
    inherited: &[&str],
) -> BTreeMap<OsString, Option<OsString>> {
    let mut command = Command::new(provider);
    home.apply_over(&mut command, provider, inherited.iter().map(OsString::from));
    command
        .get_envs()
        .map(|(name, value)| (name.to_owned(), value.map(OsStr::to_owned)))
        .collect()
}

fn account() -> ProviderHome {
    ProviderHome::Account(Path::new("account-home").into())
}

#[test]
fn the_default_account_leaves_the_environment_untouched() {
    for (provider, inherited) in [
        ("claude", CLAUDE_INHERITED.as_slice()),
        ("codex", CODEX_INHERITED.as_slice()),
    ] {
        assert!(applied(&ProviderHome::Default, provider, inherited).is_empty());
    }
}

#[test]
fn an_added_claude_account_replaces_every_inherited_identity() {
    let environment = applied(&account(), "claude", &CLAUDE_INHERITED);
    for name in CLAUDE_INHERITED {
        assert_eq!(environment.get(OsStr::new(name)), Some(&None), "{name}");
    }
    assert_eq!(
        environment[OsStr::new("CLAUDE_CONFIG_DIR")],
        Some("account-home".into())
    );
    assert_eq!(
        environment[OsStr::new("ANTHROPIC_CONFIG_DIR")],
        Some(Path::new("account-home").join("anthropic").into())
    );
}

#[test]
fn an_added_codex_account_replaces_every_inherited_identity() {
    let environment = applied(&account(), "codex", &CODEX_INHERITED);
    for name in CODEX_INHERITED {
        assert_eq!(environment.get(OsStr::new(name)), Some(&None), "{name}");
    }
    assert_eq!(
        environment[OsStr::new("CODEX_HOME")],
        Some("account-home".into())
    );
}

#[test]
fn an_inherited_home_never_replaces_the_account_home() {
    for (provider, name) in [
        ("claude", "CLAUDE_CONFIG_DIR"),
        ("claude", "ANTHROPIC_CONFIG_DIR"),
        ("codex", "CODEX_HOME"),
    ] {
        let environment = applied(&account(), provider, &[name]);
        assert!(environment[OsStr::new(name)].is_some(), "{name}");
    }
}

#[test]
fn names_are_matched_whatever_their_case() {
    assert!(overrides_account("claude", OsStr::new("Anthropic_Api_Key")));
    assert!(overrides_account("codex", OsStr::new("codex_api_key")));
}

#[test]
fn unrelated_variables_reach_an_added_account() {
    let names = [
        "PATH",
        "HOME",
        "HTTPS_PROXY",
        "CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS",
    ];
    for provider in ["claude", "codex"] {
        let environment = applied(&account(), provider, &names);
        assert!(
            names
                .iter()
                .all(|name| !environment.contains_key(OsStr::new(name)))
        );
    }
}
