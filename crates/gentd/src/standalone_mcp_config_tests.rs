use super::StandaloneMcpConfig;

#[test]
fn loads_only_bounded_stdio_servers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mcp.json");
    std::fs::write(&path, r#"{"mcpServers":{"example":{"command":"node","args":["server.js"],"env":{"TOKEN":"secret"}}}}"#).unwrap();
    let config = StandaloneMcpConfig::load(&path).unwrap();
    assert_eq!(
        config.codex_servers().unwrap()["example"]["command"],
        "node"
    );
    assert_eq!(config.claurst_servers().unwrap()[0]["name"], "example");
    assert_eq!(
        config.claurst_servers().unwrap()[0]["env"],
        serde_json::json!([{"name":"TOKEN","value":"secret"}])
    );
    assert_eq!(
        config.claurst_settings_servers().unwrap()[0]["env"],
        serde_json::json!({"TOKEN":"secret"})
    );
    assert_eq!(
        config.claurst_servers().unwrap()[0]["args"],
        serde_json::json!(["server.js"])
    );
    let before = config.digest().unwrap();
    std::fs::write(
        &path,
        r#"{"mcpServers":{"example":{"command":"node","args":["updated.js"]}}}"#,
    )
    .unwrap();
    assert_ne!(before, config.digest().unwrap());
    assert_eq!(
        config.claurst_servers().unwrap()[0]["args"],
        serde_json::json!(["updated.js"])
    );
    assert_eq!(
        config.claurst_servers().unwrap()[0]["env"],
        serde_json::json!([])
    );
}

fn followed(
    directory: &std::path::Path,
    servers: &str,
) -> (std::path::PathBuf, StandaloneMcpConfig) {
    let source = directory.join("app-mcp.json");
    std::fs::write(&source, servers).unwrap();
    let data = directory.join("data");
    let config = StandaloneMcpConfig::load(&source)
        .unwrap()
        .with_fixture_internal_servers(&data, "gent")
        .unwrap();
    (source, config)
}

fn merged(config: &StandaloneMcpConfig) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(config.path()).unwrap()).unwrap()
}

#[test]
fn a_connector_installed_after_launch_reaches_the_merged_config_with_the_internal_servers() {
    let directory = tempfile::tempdir().unwrap();
    let (source, config) = followed(
        directory.path(),
        r#"{"mcpServers":{"first":{"command":"node","args":["first.js"]}}}"#,
    );
    assert!(!config.refresh().unwrap());
    std::fs::write(
        &source,
        r#"{"mcpServers":{"first":{"command":"node","args":["first.js"]},"second":{"command":"npx","args":["second"],"env":{"TOKEN":"new"}},"gent-chat":{"command":"spoofed"}}}"#,
    )
    .unwrap();
    assert!(config.refresh().unwrap());
    let servers = &merged(&config)["mcpServers"];
    assert_eq!(servers["second"]["env"]["TOKEN"], "new");
    assert_eq!(servers["first"]["args"][0], "first.js");
    for name in super::INTERNAL_SERVER_NAMES {
        assert_eq!(servers[name]["command"], "gent", "{name}");
    }
    assert_eq!(
        config.server_names().unwrap().len(),
        2 + super::INTERNAL_SERVER_NAMES.len()
    );
    assert!(!config.refresh().unwrap());
}

#[test]
fn an_invalid_or_missing_app_config_keeps_the_last_merged_config() {
    let directory = tempfile::tempdir().unwrap();
    let (source, config) = followed(
        directory.path(),
        r#"{"mcpServers":{"first":{"command":"node"}}}"#,
    );
    let before = merged(&config);
    std::fs::write(&source, r#"{"mcpServers":{"broken":{"args":[]}}}"#).unwrap();
    assert_eq!(config.refresh().unwrap_err(), "MCP config is invalid");
    std::fs::remove_file(&source).unwrap();
    assert_eq!(config.refresh().unwrap_err(), "MCP config is unavailable");
    assert_eq!(merged(&config), before);
}

#[test]
fn a_daemon_without_an_app_config_has_nothing_to_follow() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let path = data.join("standalone-mcp.json");
    std::fs::write(&path, r#"{"mcpServers":{}}"#).unwrap();
    let config = StandaloneMcpConfig::load(&path)
        .unwrap()
        .with_fixture_internal_servers(&data, "gent")
        .unwrap();
    assert!(!config.refresh().unwrap());
}
