use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Result},
    path::{MAIN_SEPARATOR, Path},
};

use super::{account_file, invalid, write};

pub(super) struct SharedSettings {
    file: &'static str,
    keys: &'static [&'static str],
    format: Format,
}

#[derive(Clone, Copy)]
enum Format {
    Json,
    Toml,
}

pub(super) const CLAUDE: SharedSettings = SharedSettings {
    file: "settings.json",
    keys: &[
        "allowedHttpHookUrls",
        "alwaysThinkingEnabled",
        "attribution",
        "autoMode",
        "claudeMdExcludes",
        "cleanupPeriodDays",
        "crossSessionInbound",
        "deniedMcpServers",
        "disableAllHooks",
        "disableArtifact",
        "disableAutoMode",
        "disableBundledSkills",
        "disableClaudeAiConnectors",
        "disabledMcpjsonServers",
        "disableRemoteControl",
        "disableSkillShellExecution",
        "disableWorkflows",
        "enableArtifact",
        "hooks",
        "httpHookAllowedEnvVars",
        "isolatePeerMachines",
        "language",
        "outputStyle",
        "permissions",
        "respectGitignore",
        "sandbox",
        "skillOverrides",
        "syncClaudeAiPlugins",
        "syncClaudeAiSkills",
        "useAutoModeDuringPlan",
    ],
    format: Format::Json,
};
pub(super) const CODEX: SharedSettings = SharedSettings {
    file: "config.toml",
    keys: &[
        "approval_policy",
        "default_permissions",
        "developer_instructions",
        "hooks",
        "permissions",
        "sandbox_mode",
        "sandbox_workspace_write",
        "shell_environment_policy",
    ],
    format: Format::Toml,
};

pub(super) fn settings(
    shared: &SharedSettings,
    source: &Path,
    home: &Path,
    held: &[String],
) -> Result<Vec<String>> {
    let user = match fs::read_to_string(source.join(shared.file)) {
        Ok(text) => text,
        Err(error)
            if error.kind() == ErrorKind::NotFound
                && fs::symlink_metadata(source.join(shared.file)).is_err() =>
        {
            String::new()
        }
        Err(error) => return Err(error),
    };
    let target = home.join(shared.file);
    let account = account_file(&target)?
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    let (merged, keys) = match shared.format {
        Format::Json => {
            let (merged, keys) = overlay(
                json(&user)?,
                json(&account).unwrap_or_default(),
                shared.keys,
                held,
            );
            (serde_json::to_string_pretty(&merged)?, keys)
        }
        Format::Toml => {
            let mut user = toml(&user)?;
            carry_hook_trust(&mut user, source, home);
            let (merged, keys) =
                overlay(user, toml(&account).unwrap_or_default(), shared.keys, held);
            let merged = ::toml::to_string(&merged)
                .map_err(|_| invalid("the merged settings are invalid"))?;
            (merged, keys)
        }
    };
    if !keys.is_empty() || !held.is_empty() {
        write(&target, merged.as_bytes())?;
    }
    Ok(keys)
}

fn overlay<V>(
    user: BTreeMap<String, V>,
    mut account: BTreeMap<String, V>,
    shared: &[&str],
    held: &[String],
) -> (BTreeMap<String, V>, Vec<String>) {
    account.retain(|key, _| !held.contains(key));
    let user = user
        .into_iter()
        .filter(|(key, _)| shared.contains(&key.as_str()))
        .collect::<BTreeMap<_, _>>();
    let keys = user.keys().cloned().collect();
    account.extend(user);
    (account, keys)
}

fn json(text: &str) -> Result<BTreeMap<String, serde_json::Value>> {
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str(text).map_err(|_| invalid("the user's settings cannot be parsed"))
}

fn toml(text: &str) -> Result<BTreeMap<String, ::toml::Value>> {
    ::toml::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| invalid("the user's settings cannot be parsed"))
}

fn carry_hook_trust(user: &mut BTreeMap<String, ::toml::Value>, source: &Path, home: &Path) {
    let Some(state) = user
        .get_mut("hooks")
        .and_then(|hooks| hooks.get_mut("state"))
        .and_then(::toml::Value::as_table_mut)
    else {
        return;
    };
    let sources = [plain(source), resolved(source)];
    let home = resolved(home);
    *state = std::mem::take(state)
        .into_iter()
        .map(|(key, value)| {
            let moved = sources
                .iter()
                .find_map(|source| key.strip_prefix(source.as_str()))
                .filter(|rest| rest.starts_with(['/', MAIN_SEPARATOR]))
                .map(|rest| format!("{home}{rest}"));
            (moved.unwrap_or(key), value)
        })
        .collect();
}

fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .trim_end_matches(['/', MAIN_SEPARATOR])
        .to_owned()
}

fn resolved(path: &Path) -> String {
    plain(&fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}
