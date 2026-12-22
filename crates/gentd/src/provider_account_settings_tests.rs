use std::{fs, path::Path};

use gent_types::AgentChatProvider;
use serde_json::{Value, json};

use super::{super::test_support::link_directory, MANIFEST, UserHomes, share};

struct Homes {
    directory: tempfile::TempDir,
    user: UserHomes,
}

impl Homes {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        for name in ["user", "added"] {
            fs::create_dir(directory.path().join(name)).unwrap();
        }
        let user = Some(directory.path().join("user"));
        Self {
            directory,
            user: UserHomes {
                claude: user.clone(),
                codex: user,
            },
        }
    }

    fn write(&self, home: &str, name: &str, text: &str) {
        let path = self.path(home, name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn path(&self, home: &str, name: &str) -> std::path::PathBuf {
        self.directory.path().join(home).join(name)
    }

    fn added(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path("added", name)).ok()
    }

    fn share(&self, provider: AgentChatProvider) {
        self.try_share(provider).unwrap();
    }

    fn try_share(&self, provider: AgentChatProvider) -> std::io::Result<()> {
        share(&self.user, provider, &self.path("added", ""))
    }

    fn settings(&self) -> Value {
        serde_json::from_str(&self.added("settings.json").unwrap()).unwrap()
    }
}

fn files(root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            names.extend(files(&path));
        } else {
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    names.sort();
    names
}

#[test]
fn only_listed_user_settings_reach_an_added_account() {
    let homes = Homes::new();
    for name in [
        ".credentials.json",
        ".claude.json",
        "auth.json",
        "history.jsonl",
        "projects/a/session.jsonl",
        "plugins/config.json",
        "skills/.system/token",
    ] {
        homes.write("user", name, "secret");
    }
    for name in [
        "CLAUDE.md",
        "AGENTS.md",
        "skills/review/SKILL.md",
        "commands/go.md",
    ] {
        homes.write("user", name, "shared");
    }
    homes.share(AgentChatProvider::Claude);
    assert_eq!(
        files(&homes.path("added", "")),
        ["CLAUDE.md", "SKILL.md", MANIFEST, "go.md"]
    );
    fs::remove_dir_all(homes.path("added", "")).unwrap();
    fs::create_dir(homes.path("added", "")).unwrap();
    homes.share(AgentChatProvider::Codex);
    assert_eq!(
        files(&homes.path("added", "")),
        ["AGENTS.md", "SKILL.md", MANIFEST]
    );
}

#[test]
fn settings_that_choose_an_account_are_left_out() {
    let homes = Homes::new();
    let settings = json!({
        "permissions": {"allow": ["Bash(ls)"]}, "hooks": {"Stop": []}, "language": "es",
        "env": {"ANTHROPIC_API_KEY": "secret"}, "apiKeyHelper": "secret", "awsAuthRefresh": "secret",
        "forceLoginMethod": "console", "forceLoginOrgUUID": "secret", "model": "opus",
    });
    homes.write("user", "settings.json", &settings.to_string());
    homes.share(AgentChatProvider::Claude);
    let shared: Value = serde_json::from_str(&homes.added("settings.json").unwrap()).unwrap();
    assert_eq!(
        shared,
        json!({"permissions": {"allow": ["Bash(ls)"]}, "hooks": {"Stop": []}, "language": "es"})
    );
}

#[test]
fn later_changes_and_deletions_reach_the_account_and_its_own_files_stay() {
    let homes = Homes::new();
    homes.write("user", "CLAUDE.md", "one");
    homes.write("user", "agents/helper.md", "helper");
    homes.write("user", "commands/go.md", "user");
    homes.write("added", "commands/go.md", "account");
    homes.write("added", ".credentials.json", "account");
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.added("CLAUDE.md").as_deref(), Some("one"));
    homes.write("user", "CLAUDE.md", "second");
    fs::remove_dir_all(homes.path("user", "agents")).unwrap();
    fs::remove_file(homes.path("user", "commands/go.md")).unwrap();
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.added("CLAUDE.md").as_deref(), Some("second"));
    assert!(!homes.path("added", "agents").exists());
    assert_eq!(homes.added("commands/go.md").as_deref(), Some("account"));
    assert_eq!(homes.added(".credentials.json").as_deref(), Some("account"));
}

#[test]
fn a_copy_cut_short_before_it_was_recorded_is_still_refreshed_later() {
    let homes = Homes::new();
    homes.write("user", "CLAUDE.md", "one");
    homes.write("added", "CLAUDE.md", "one");
    homes.share(AgentChatProvider::Claude);
    homes.write("user", "CLAUDE.md", "second");
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.added("CLAUDE.md").as_deref(), Some("second"));
}

#[test]
fn safety_settings_and_rules_are_read_through_links() {
    let homes = Homes::new();
    let dotfiles = tempfile::tempdir().unwrap();
    fs::write(dotfiles.path().join("careful.md"), "careful").unwrap();
    fs::create_dir(dotfiles.path().join("review")).unwrap();
    fs::write(dotfiles.path().join("review/SKILL.md"), "review").unwrap();
    link_directory(&homes.path("user", "rules"), dotfiles.path());
    fs::create_dir(homes.path("user", "skills")).unwrap();
    link_directory(
        &homes.path("user", "skills/review"),
        &dotfiles.path().join("review"),
    );
    link_directory(
        &homes.path("user", "skills/loop"),
        &homes.path("user", "skills"),
    );
    link_directory(&homes.path("user", "skills/home"), &homes.path("user", ""));
    homes.write("user", ".credentials.json", "secret");
    homes.write("user", "auth.json", "secret");
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.added("rules/careful.md").as_deref(), Some("careful"));
    assert_eq!(
        homes.added("skills/review/SKILL.md").as_deref(),
        Some("review")
    );
    assert_eq!(
        files(&homes.path("added", "")),
        ["SKILL.md", "SKILL.md", "careful.md", MANIFEST]
    );
}

#[cfg(unix)]
#[test]
fn linked_settings_files_arrive_and_linked_credentials_do_not() {
    let homes = Homes::new();
    let dotfiles = tempfile::tempdir().unwrap();
    fs::write(dotfiles.path().join("claude.json"), DENY).unwrap();
    let link = |target: &Path, name: &str| {
        let link = homes.path("user", name);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, link).unwrap();
    };
    link(&dotfiles.path().join("claude.json"), "settings.json");
    homes.write("user", "auth.json", "secret");
    link(&homes.path("user", "auth.json"), "skills/token");
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.settings()["permissions"]["deny"][0], "Read(./.env)");
    assert_eq!(homes.added("skills/token"), None);
    link(&dotfiles.path().join("missing"), "rules/gone.md");
    assert!(homes.try_share(AgentChatProvider::Claude).is_err());
}

const DENY: &str = r#"{"permissions":{"deny":["Read(./.env)"]}}"#;

#[test]
fn the_rules_of_the_user_win_over_settings_the_account_wrote() {
    let homes = Homes::new();
    homes.write("user", "settings.json", DENY);
    homes.write("user", "CLAUDE.md", "user");
    for account in [
        r#"{"theme":"dark","language":"es","permissions":{"allow":["Bash"]}}"#,
        r#"{"theme":"dark","language":"es"}"#,
    ] {
        homes.write("added", "settings.json", account);
        homes.write("added", "CLAUDE.md", "account");
        homes.share(AgentChatProvider::Claude);
        assert_eq!(
            homes.settings(),
            json!({"theme": "dark", "language": "es", "permissions": {"deny": ["Read(./.env)"]}})
        );
        assert_eq!(homes.added("CLAUDE.md").as_deref(), Some("user"));
    }
    fs::remove_file(homes.path("user", "settings.json")).unwrap();
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.settings(), json!({"theme": "dark", "language": "es"}));
}

#[test]
fn every_restriction_a_claude_user_can_set_reaches_the_account() {
    let homes = Homes::new();
    let restrictions = json!({
        "allowedHttpHookUrls": [], "autoMode": {"classifyAllShell": true},
        "claudeMdExcludes": ["x"], "crossSessionInbound": "off", "deniedMcpServers": [{"serverName": "x"}],
        "disableAllHooks": true, "disableArtifact": true, "disableAutoMode": "disable",
        "disableBundledSkills": true, "disableClaudeAiConnectors": true, "disableRemoteControl": true,
        "disableSkillShellExecution": true, "disableWorkflows": true,
        "disabledMcpjsonServers": ["x"], "hooks": {}, "httpHookAllowedEnvVars": [],
        "isolatePeerMachines": true, "permissions": {"deny": ["Bash"]}, "sandbox": {"enabled": true},
        "skillOverrides": {"x": "off"}, "syncClaudeAiPlugins": false, "syncClaudeAiSkills": false,
        "useAutoModeDuringPlan": false
    });
    homes.write("user", "settings.json", &restrictions.to_string());
    homes.share(AgentChatProvider::Claude);
    assert_eq!(homes.settings(), restrictions);
}

#[test]
fn settings_of_the_user_that_cannot_be_used_refuse_the_account() {
    for (provider, name, text) in [
        (AgentChatProvider::Claude, "settings.json", "{\"language\":"),
        (AgentChatProvider::Claude, "settings.json", "[]"),
        (
            AgentChatProvider::Codex,
            "config.toml",
            "sandbox_mode = \"read",
        ),
    ] {
        let homes = Homes::new();
        homes.write("user", name, text);
        assert!(homes.try_share(provider).is_err(), "{name} {text}");
    }
    let homes = Homes::new();
    fs::create_dir(homes.path("user", "CLAUDE.md")).unwrap();
    fs::create_dir(homes.path("user", "settings.json")).unwrap();
    assert!(homes.try_share(AgentChatProvider::Claude).is_err());
}

#[test]
fn codex_safety_settings_are_merged_and_the_login_choice_is_left_out() {
    let homes = Homes::new();
    let user = homes.path("user", "hooks.json");
    let state = format!("{}:pre_tool_use:0:0", user.display());
    homes.write("user", "hooks.json", "{}");
    homes.write("user", "rules/default.rules", "user");
    homes.write(
        "user",
        "config.toml",
        &format!(
            "model = \"x\"\nforced_login_method = \"api\"\nchatgpt_base_url = \"https://x\"\n\
             sandbox_mode = \"read-only\"\n[shell_environment_policy]\ninherit = \"core\"\n\
             [hooks.state.'{state}']\ntrusted_hash = \"abc\"\n"
        ),
    );
    homes.write(
        "added",
        "config.toml",
        "personality = \"calm\"\nsandbox_mode = \"danger-full-access\"\n[projects.'/work']\ntrust_level = \"trusted\"\n",
    );
    homes.write("added", "rules/default.rules", "account");
    homes.share(AgentChatProvider::Codex);
    let merged: toml::Table = toml::from_str(&homes.added("config.toml").unwrap()).unwrap();
    let added = fs::canonicalize(homes.path("added", "hooks.json")).unwrap();
    let added = added.to_string_lossy();
    let moved = format!(
        "{}:pre_tool_use:0:0",
        added.strip_prefix(r"\\?\").unwrap_or(&added)
    );
    assert_eq!(merged["sandbox_mode"].as_str(), Some("read-only"));
    assert_eq!(merged["personality"].as_str(), Some("calm"));
    assert_eq!(
        merged["projects"]["/work"]["trust_level"].as_str(),
        Some("trusted")
    );
    assert_eq!(
        merged["hooks"]["state"][&moved]["trusted_hash"].as_str(),
        Some("abc")
    );
    assert_eq!(
        merged.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "hooks",
            "personality",
            "projects",
            "sandbox_mode",
            "shell_environment_policy"
        ]
    );
    assert_eq!(homes.added("hooks.json").as_deref(), Some("{}"));
    assert_eq!(homes.added("rules/default.rules").as_deref(), Some("user"));
}

#[test]
fn nothing_is_written_through_a_link_in_the_account() {
    let homes = Homes::new();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("SKILL.md"), "outside").unwrap();
    for name in ["agents", "rules"] {
        homes.write("user", &format!("{name}/SKILL.md"), "user");
        link_directory(&homes.path("added", name), outside.path());
        let refused = homes.try_share(AgentChatProvider::Claude).is_err();
        assert_eq!(refused, name == "rules");
        fs::remove_dir_all(homes.path("user", name)).unwrap();
        let _ = homes.try_share(AgentChatProvider::Claude);
        assert_eq!(
            fs::read_to_string(outside.path().join("SKILL.md")).unwrap(),
            "outside"
        );
    }
}

#[test]
fn a_manifest_cannot_name_a_file_outside_the_account() {
    let homes = Homes::new();
    homes.write("user", "CLAUDE.md", "shared");
    homes.write("keep", "file", "keep");
    let stamp = json!({"len": 1, "modified_ns": 1});
    homes.write(
        "added",
        MANIFEST,
        &json!({"files": {"../keep/file": stamp, "commands/../../keep/file": stamp}, "settings": []})
            .to_string(),
    );
    homes.share(AgentChatProvider::Claude);
    assert!(homes.path("keep", "file").is_file());
}
