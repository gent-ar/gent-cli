use serde_json::{Value, json};

use crate::codex_session::{
    CodexAppServerSession, CodexSessionConfig, CodexSessionError, CodexSessionIngress,
    CodexTurnOptions,
};

fn started(options: CodexTurnOptions) -> (CodexAppServerSession, Vec<Value>) {
    let (mut session, _) = CodexAppServerSession::start(CodexSessionConfig {
        working_directory: Some("/empty".into()),
        resume_thread_id: None,
        turn_options: options,
        mcp_servers: None,
    })
    .unwrap();
    let sent = sent(session.receive(&json!({"id": 1, "result": {}})).unwrap());
    (session, sent)
}

fn sent(ingress: CodexSessionIngress) -> Vec<Value> {
    let CodexSessionIngress::Send(frames) = ingress else {
        panic!("expected frames, got {ingress:?}");
    };
    frames
        .iter()
        .map(|frame| serde_json::from_slice(frame).unwrap())
        .collect()
}

#[test]
fn a_text_only_thread_starts_without_tools_and_without_the_users_servers() {
    let (mut session, frames) = started(CodexTurnOptions::text("gpt").unwrap());
    assert_eq!(frames[0]["method"], "initialized");
    assert_eq!(frames[1]["method"], "config/read");
    let reply = json!({"id": frames[1]["id"], "result": {"config": {
        "mcp_servers": {"files": {"command": "files"}, "gent-chat": {"command": "gent"}}
    }}});
    let frames = sent(session.receive(&reply).unwrap());
    let params = &frames[0]["params"];
    assert_eq!(frames[0]["method"], "thread/start");
    assert_eq!(params["environments"], json!([]));
    assert_eq!(params["ephemeral"], true);
    assert!(params.get("developerInstructions").is_none());
    let config = &params["config"];
    assert_eq!(
        config["mcp_servers"],
        json!({"files": {"enabled": false}, "gent-chat": {"enabled": false}})
    );
    assert_eq!(config["web_search"], "disabled");
    for feature in ["shell_tool", "unified_exec", "multi_agent", "apps", "hooks"] {
        assert_eq!(config[format!("features.{feature}")], false, "{feature}");
    }
}

#[test]
fn a_text_only_thread_never_starts_when_the_users_servers_are_unknown() {
    for reply in [
        json!({"id": 2, "error": {"code": -32600, "message": "unknown method"}}),
        json!({"id": 2, "result": {}}),
        json!({"id": 2, "result": {"config": {"mcp_servers": ["files"]}}}),
    ] {
        let (mut session, _) = started(CodexTurnOptions::text("gpt").unwrap());
        session.receive(&reply).unwrap_err();
        assert_eq!(
            session.start_turn("write").unwrap_err(),
            CodexSessionError::SessionFailed,
            "{reply}"
        );
    }
}

#[test]
fn a_text_only_thread_of_the_default_model_keeps_its_restrictions() {
    let (mut session, frames) = started(CodexTurnOptions::text("default").unwrap());
    let frames = sent(
        session
            .receive(&json!({"id": frames[1]["id"], "result": {"config": {}}}))
            .unwrap(),
    );
    assert_eq!(frames[0]["method"], "model/list");
    let models =
        json!({"id": frames[0]["id"], "result": {"data": [{"model": "gpt", "isDefault": true}]}});
    let frames = sent(session.receive(&models).unwrap());
    assert_eq!(frames[0]["params"]["model"], "gpt");
    assert_eq!(frames[0]["params"]["config"]["features.shell_tool"], false);
}

#[test]
fn an_ordinary_thread_neither_reads_the_configuration_nor_loses_tools() {
    let (_, frames) = started(CodexTurnOptions::summary("gpt").unwrap());
    assert_eq!(frames[1]["method"], "thread/start");
    assert_eq!(frames[1]["params"], json!({"cwd": "/empty"}));
}
