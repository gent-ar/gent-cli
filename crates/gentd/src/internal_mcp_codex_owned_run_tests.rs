use super::internal_mcp_owned_run_support::*;
use crate::{
    codex_prompt_lifecycle::CodexPromptExecution, permission_preflight::PermissionPreflight,
};
use gent_ports::PublicProviderRunner;
use gent_types::*;
use std::sync::Arc;
#[test]
fn codex_actual_preflight_uses_started_selected_map_and_revokes_on_release_or_config_restart() {
    use gent_drivers::codex_prompt_runner::CodexPromptRunner;
    let root = tempfile::tempdir().unwrap();
    let (path, servers) = config(root.path());
    let state = Arc::new(State::default());
    let runner =
        CodexPromptRunner::new(Launcher(state.clone()), buffer(), None, Some(path.clone()));
    let policy = policy();
    let name = "mcp__gent_goal__gent_goal_update";
    let selected = crate::conversation_scoped_mcp::scope_server_map(&servers, "conversation");
    let prompt = codex_start(root.path(), &selected);
    runner
        .prepare_codex_prompt("run".into(), "conversation".into(), prompt.clone())
        .unwrap();
    assert_eq!(
        runner.permission_preflight(
            &preflight(Some(&injection(root.path()))),
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
    let lock = lock(root.path(), "codex");
    PublicProviderRunner::start(&runner, "run", &lock).unwrap();
    assert_eq!(
        runner.permission_preflight(&preflight(None), &policy, &request(name)),
        PermissionPreflight::Ask
    );
    let different =
        crate::standalone_mcp_config::InjectedInternalMcp::fixture(root.path(), "different-cli");
    assert_eq!(
        runner.permission_preflight(&preflight(Some(&different)), &policy, &request(name)),
        PermissionPreflight::Ask
    );
    for name in [
        name,
        "mcp__gent-goal__gent_goal_update",
        "mcp__gent_chat__gent_chat_list",
        "mcp__gent-chat__gent_chat_create",
    ] {
        assert_eq!(
            runner.permission_preflight(
                &preflight(Some(&injection(root.path()))),
                &policy,
                &request(name)
            ),
            PermissionPreflight::Allow
        );
    }
    for unproven in [
        "mcp__gent_goal__anything",
        "mcp__gent-goal__gent_chat_create",
        "mcp__gent-chat",
    ] {
        assert_eq!(
            runner.permission_preflight(
                &preflight(Some(&injection(root.path()))),
                &policy,
                &request(unproven)
            ),
            PermissionPreflight::Ask
        );
    }
    assert_eq!(
        runner.permission_preflight(
            &crate::permission_preflight::PreflightContext {
                conversation_id: "other",
                ..preflight(Some(&injection(root.path())))
            },
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
    assert_eq!(
        runner.permission_preflight(
            &crate::permission_preflight::PreflightContext {
                run_id: "other",
                ..preflight(Some(&injection(root.path())))
            },
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
    assert_eq!(
        runner.permission_preflight(
            &crate::permission_preflight::PreflightContext {
                conversation_id: "other",
                ..preflight(Some(&injection(root.path())))
            },
            &policy,
            &request("mcp__gent-chat__gent_chat_list")
        ),
        PermissionPreflight::Ask
    );
    assert_eq!(
        runner.permission_preflight(
            &crate::permission_preflight::PreflightContext {
                disallowed: &["mcp__gent-goal__*".into()],
                ..preflight(Some(&injection(root.path())))
            },
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
    for mode in [PermissionMode::Autonomous, PermissionMode::Bypass] {
        let mut broad = policy.clone();
        broad.mode = mode;
        assert_eq!(
            runner.permission_preflight(
                &preflight(Some(&injection(root.path()))),
                &broad,
                &request(name)
            ),
            PermissionPreflight::Ask
        );
    }
    std::fs::write(&path, "{\"mcpServers\":{}}").unwrap();
    assert!(runner.refresh_mcp_config("run").unwrap());
    assert_eq!(
        runner.permission_preflight(
            &preflight(Some(&injection(root.path()))),
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
    runner
        .prepare_codex_prompt("run".into(), "conversation".into(), prompt)
        .unwrap();
    PublicProviderRunner::start(&runner, "run", &lock).unwrap();
    runner.release_session("run").unwrap();
    assert_eq!(
        runner.permission_preflight(
            &preflight(Some(&injection(root.path()))),
            &policy,
            &request(name)
        ),
        PermissionPreflight::Ask
    );
}

#[test]
fn codex_shares_the_session_internal_exemption_but_not_for_mcp_aliases() {
    use gent_drivers::codex_prompt_runner::CodexPromptRunner;
    let root = tempfile::tempdir().unwrap();
    let (path, servers) = config(root.path());
    let state = Arc::new(State::default());
    let runner = CodexPromptRunner::new(Launcher(state.clone()), buffer(), None, Some(path));
    let selected = crate::conversation_scoped_mcp::scope_server_map(&servers, "conversation");
    let prompt = codex_start(root.path(), &selected);
    runner
        .prepare_codex_prompt("run".into(), "conversation".into(), prompt)
        .unwrap();
    PublicProviderRunner::start(&runner, "run", &lock(root.path(), "codex")).unwrap();
    for mode in [
        PermissionMode::AskEveryTime,
        PermissionMode::AutoAcceptEdits,
        PermissionMode::Autonomous,
        PermissionMode::Bypass,
    ] {
        for containment in [Containment::Sandboxed, Containment::Unsandboxed] {
            let mut policy = policy();
            policy.mode = mode;
            policy.containment = containment;
            for tool in ["Agent", "Task", "ScheduleWakeup"] {
                assert_eq!(
                    runner.permission_preflight(&preflight(None), &policy, &request(tool)),
                    PermissionPreflight::Allow,
                    "{tool} {mode:?} {containment:?}"
                );
            }
            assert_eq!(
                runner.permission_preflight(
                    &preflight(None),
                    &policy,
                    &request("mcp__third-party__Agent")
                ),
                if mode == PermissionMode::Bypass && containment == Containment::Unsandboxed {
                    PermissionPreflight::Allow
                } else {
                    PermissionPreflight::Ask
                },
                "{mode:?} {containment:?}"
            );
        }
    }
}

fn preflight(
    injection: Option<&crate::standalone_mcp_config::InjectedInternalMcp>,
) -> crate::permission_preflight::PreflightContext<'_> {
    crate::permission_preflight::PreflightContext {
        run_id: "run",
        conversation_id: "conversation",
        disallowed: &[],
        injection,
        host_epoch: HostEpoch(1),
    }
}

fn codex_start(
    root: &std::path::Path,
    selected: &serde_json::Value,
) -> gent_drivers::codex_prompt_runner::CodexPromptStart {
    gent_drivers::codex_prompt_runner::CodexPromptStart {
        home: gent_drivers::ProviderHome::Default,
        working_directory: None,
        workspace_root: root.into(),
        workspace_access: SandboxWorkspaceAccess::ReadWrite,
        prompt: "test".into(),
        fresh_context: None,
        turn_options: gent_drivers::codex_session::CodexTurnOptions::from_selection(
            &selection(AgentChatProvider::Codex),
            None,
        )
        .unwrap(),
        attachments: vec![],
        mcp_servers: Some(selected.clone()),
        interrupted_reply: None,
    }
}
