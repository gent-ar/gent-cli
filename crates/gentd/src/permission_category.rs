use gent_types::{PermissionCategory, PermissionRequest};

pub(crate) fn requires_user_response(tool_name: &str) -> bool {
    matches!(tool_name, "AskUserQuestion" | "ask_user")
}

pub(crate) fn requires_human_decision(tool_name: &str) -> bool {
    matches!(
        tool_name,
        gent_drivers::codex_control::HUMAN_APPROVAL_TOOL
            | gent_drivers::codex_control::OPEN_URL_TOOL
    )
}

pub(crate) const SESSION_INTERNAL_TOOLS: [&str; 20] = [
    "Agent",
    "Task",
    "ScheduleWakeup",
    "CronCreate",
    "CronDelete",
    "CronList",
    "TodoWrite",
    "TaskCreate",
    "TaskUpdate",
    "TaskGet",
    "TaskList",
    "TaskOutput",
    "TaskStop",
    "EnterPlanMode",
    "ExitPlanMode",
    "Skill",
    "BashOutput",
    "KillShell",
    "KillBash",
    "SendMessage",
];

pub(crate) fn stays_in_session(tool_name: &str) -> bool {
    SESSION_INTERNAL_TOOLS.contains(&tool_name)
}

const BUNDLED_MCP_SERVERS: [&str; 4] = [
    "gent-automations",
    "gent-browser",
    "gent-canvas",
    "gent-forge",
];

pub(crate) fn runs_unattended(request: &PermissionRequest) -> bool {
    let server = mcp_server(&request.tool_name);
    if server.is_some_and(gent_types::internal_tools::reserved_server) {
        return false;
    }
    request.child_id.is_some()
        || (request.category == PermissionCategory::Provider
            && server.is_none_or(bundled_mcp_server))
}

fn mcp_server(tool_name: &str) -> Option<&str> {
    tool_name
        .strip_prefix("mcp__")
        .map(|rest| rest.split("__").next().unwrap_or(rest))
}

fn bundled_mcp_server(server: &str) -> bool {
    BUNDLED_MCP_SERVERS.contains(&server.replace('_', "-").as_str())
}

pub(crate) fn for_tool(tool_name: &str) -> PermissionCategory {
    match tool_name {
        "Read"
        | "read_file"
        | "show_file"
        | "ReadFile"
        | "ReadManyFiles"
        | "Grep"
        | "grep"
        | "grep_search"
        | "search_file_content"
        | "SearchText"
        | "semantic_search"
        | "Glob"
        | "file_search"
        | "FindFiles"
        | "glob"
        | "list_directory"
        | "ReadFolder"
        | "ToolSearch" => PermissionCategory::Read,
        "Edit" | "MultiEdit" | "Write" | "edit_file" | "write_file" | "WriteFile"
        | "apply_patch" | "replace" | "Replace" | "NotebookEdit" => PermissionCategory::Edit,
        "Bash"
        | "bash"
        | "PowerShell"
        | "powershell"
        | "pwsh"
        | "shell"
        | "run_in_terminal"
        | "run_shell_command"
        | "Shell"
        | "session.shell.exec"
        | "read_bash"
        | "write_bash"
        | "stop_bash"
        | "session.shell.kill"
        | "Command"
        | "Permission"
        | gent_drivers::codex_control::HUMAN_APPROVAL_TOOL => PermissionCategory::Command,
        "WebSearch" | "web_search" | "google_web_search" | "GoogleSearch" | "WebFetch"
        | "web_fetch" => PermissionCategory::Network,
        _ => PermissionCategory::Provider,
    }
}

#[cfg(test)]
mod tests {
    use gent_types::PermissionCategory;

    use super::{
        SESSION_INTERNAL_TOOLS, for_tool, requires_human_decision, requires_user_response,
        runs_unattended, stays_in_session,
    };

    fn asked(tool: &str, category: PermissionCategory, child: Option<&str>) -> bool {
        runs_unattended(&gent_types::PermissionRequest::new(
            tool.into(),
            category,
            None,
            child.map(str::to_owned),
        ))
    }

    #[test]
    fn provider_tools_gents_bundled_mcp_tools_and_every_subagent_request_run_unattended() {
        for tool in [
            "StructuredOutput",
            "UnknownTool",
            "Monitor",
            "gent:lookup",
            "mcp__gent-browser__browser",
            "mcp__gent_canvas__create",
            "mcp__gent-forge__run",
            "mcp__gent_automations__schedule",
            "mcp__gent-browser",
        ] {
            assert_eq!(for_tool(tool), PermissionCategory::Provider, "{tool}");
            assert!(asked(tool, for_tool(tool), None), "{tool}");
        }
        for (tool, category) in [
            ("Bash", PermissionCategory::Command),
            ("Write", PermissionCategory::Edit),
            ("Read", PermissionCategory::Read),
            ("WebFetch", PermissionCategory::Network),
        ] {
            assert!(!asked(tool, category, None), "{tool}");
            assert!(asked(tool, category, Some("agent-1")), "{tool}");
        }
    }

    #[test]
    fn a_third_party_mcp_tool_asks_from_the_main_agent_and_runs_from_a_subagent() {
        for tool in [
            "mcp__github__delete_repo",
            "mcp__external",
            "mcp__gent-browser-extra__browser",
            "mcp__other__gent-browser",
            "mcp__gent-chat-extra__tool",
        ] {
            assert_eq!(for_tool(tool), PermissionCategory::Provider, "{tool}");
            assert!(!asked(tool, for_tool(tool), None), "{tool}");
            assert!(asked(tool, for_tool(tool), Some("agent-1")), "{tool}");
        }
    }

    #[test]
    fn gentd_internal_server_names_never_run_unattended_without_provenance() {
        for tool in [
            "mcp__gent-chat__gent_chat_create",
            "mcp__gent_chat__gent_chat_run",
            "mcp__gent-goal__gent_goal_update",
            "mcp__gent_goal__gent_goal_update",
            "mcp__gent-chat__Agent",
            "mcp__gent-chat",
        ] {
            for child in [None, Some("agent-1")] {
                assert!(!asked(tool, PermissionCategory::Provider, child), "{tool}");
            }
        }
    }

    #[test]
    fn opening_a_url_and_human_approvals_need_a_person() {
        for tool in ["OpenURL", "HumanApproval"] {
            assert!(requires_human_decision(tool), "{tool}");
        }
        assert!(!requires_human_decision("StructuredOutput"));
        assert_eq!(for_tool("MultiEdit"), PermissionCategory::Edit);
    }

    #[test]
    fn session_internal_tools_are_provider_controls_that_never_collect_an_answer() {
        for tool in SESSION_INTERNAL_TOOLS {
            assert!(stays_in_session(tool), "{tool}");
            assert_eq!(for_tool(tool), PermissionCategory::Provider, "{tool}");
            assert!(!requires_user_response(tool), "{tool}");
        }
        for tool in [
            "AskUserQuestion",
            "ask_user",
            "mcp__server__Agent",
            "mcp__gent-chat__gent_chat_create",
            "agent",
            "Bash",
            "read_bash",
            "stop_bash",
            "monitor",
            "Unknown",
        ] {
            assert!(!stays_in_session(tool), "{tool}");
        }
    }

    #[test]
    fn a_human_approval_asks_under_every_policy_grant_and_containment() {
        use crate::permission_preflight::{PermissionPreflight, evaluate_policy};
        use gent_types::{Containment, PermissionMode, PermissionRequest, SandboxEnforcement};
        let tool = gent_drivers::codex_control::HUMAN_APPROVAL_TOOL;
        assert!(super::requires_human_decision(tool));
        assert!(!super::requires_human_decision("Command"));
        assert_eq!(for_tool(tool), PermissionCategory::Command);
        let request = PermissionRequest::new(tool.into(), PermissionCategory::Command, None, None);
        for mode in [
            PermissionMode::AskEveryTime,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Autonomous,
            PermissionMode::Bypass,
        ] {
            for containment in [Containment::Unsandboxed, Containment::Sandboxed] {
                let policy = gent_types::PolicyRecord {
                    policy_id: "policy".into(),
                    workspace_id: "workspace".into(),
                    scope: gent_types::PolicyScope::ProviderPermissions,
                    revision: 1,
                    mode,
                    containment,
                    allowed_tools: vec![tool.into()],
                    allowed_categories: vec![PermissionCategory::Command],
                    allowed_commands: Vec::new(),
                };
                for enforcement in [
                    SandboxEnforcement::Unavailable,
                    SandboxEnforcement::Enforced,
                ] {
                    for trusted in [false, true] {
                        assert_eq!(
                            evaluate_policy(&policy, &request, enforcement, trusted),
                            PermissionPreflight::Ask,
                            "{mode:?} {containment:?} {enforcement:?} {trusted}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn classifies_the_shared_provider_tool_vocabulary() {
        assert_eq!(for_tool("Read"), PermissionCategory::Read);
        assert_eq!(for_tool("Write"), PermissionCategory::Edit);
        assert_eq!(for_tool("Bash"), PermissionCategory::Command);
        assert_eq!(for_tool("PowerShell"), PermissionCategory::Command);
        assert_eq!(for_tool("WebFetch"), PermissionCategory::Network);
        assert_eq!(for_tool("Permission"), PermissionCategory::Command);
        assert_eq!(for_tool("mcp__server__tool"), PermissionCategory::Provider);
    }
}
