use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection, PermissionMode,
};

use super::{ClaudeTurnOptions, ClaudeTurnOptionsError};

#[test]
fn workspace_permissions_map_to_claude_permission_arguments() {
    for (permission, permission_mode) in [
        (PermissionMode::AskEveryTime, "manual"),
        (PermissionMode::AutoAcceptEdits, "manual"),
        (PermissionMode::Autonomous, "manual"),
        (PermissionMode::Bypass, "bypassPermissions"),
    ] {
        let options = ClaudeTurnOptions::from_selection_with_permissions(
            &selection(AgentChatMode::Agent),
            permission,
        )
        .unwrap();
        let mut arguments = Vec::new();
        options.append_arguments(&mut arguments);
        assert_eq!(arguments[0], "--settings");
        let settings: serde_json::Value = serde_json::from_str(&arguments[1]).unwrap();
        assert_eq!(settings["permissions"]["ask"], serde_json::json!(["*"]));
        assert_eq!(settings["sandbox"]["autoAllowBashIfSandboxed"], false);
        assert_eq!(
            &arguments[2..],
            [
                "--model",
                "claude-sonnet",
                "--effort",
                "high",
                "--permission-prompt-tool",
                "stdio",
                "--permission-mode",
                permission_mode
            ]
        );
    }
}

#[test]
fn every_selected_effort_reaches_claude() {
    for (effort, expected) in [
        (AgentChatEffort::Low, "low"),
        (AgentChatEffort::Medium, "medium"),
        (AgentChatEffort::High, "high"),
        (AgentChatEffort::XHigh, "xhigh"),
        (AgentChatEffort::Max, "max"),
        (AgentChatEffort::Ultra, "max"),
    ] {
        let mut selection = selection(AgentChatMode::Agent);
        selection.effort = effort;
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection(&selection)
            .unwrap()
            .append_arguments(&mut arguments);
        assert!(
            arguments
                .windows(2)
                .any(|entry| entry[0] == "--effort" && entry[1] == expected)
        );
    }
}

#[test]
fn plan_mode_uses_native_plan_with_every_shell_command_on_the_host_callback() {
    for permission in [
        PermissionMode::AskEveryTime,
        PermissionMode::AutoAcceptEdits,
        PermissionMode::Autonomous,
        PermissionMode::Bypass,
    ] {
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection_with_permissions(
            &selection(AgentChatMode::Plan),
            permission,
        )
        .unwrap()
        .append_arguments(&mut arguments);
        assert!(
            arguments
                .windows(2)
                .any(|entry| entry[0] == "--permission-mode" && entry[1] == "plan")
        );
        assert_eq!(arguments[0], "--settings");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&arguments[1]).unwrap(),
            serde_json::json!({"permissions": {"ask": ["Bash", "PowerShell"]}, "sandbox": {"autoAllowBashIfSandboxed": false}})
        );
        assert!(arguments.windows(2).any(|entry| {
            entry[0] == "--append-system-prompt" && entry[1] == super::PLAN_INSTRUCTION
        }));
    }
    assert!(super::PLAN_INSTRUCTION.contains("run shell commands"));
    assert!(super::PLAN_INSTRUCTION.contains("spawn sub-agents"));
    assert!(super::PLAN_INSTRUCTION.contains("Do not edit project files"));
}

#[test]
fn ask_mode_keeps_every_tool_on_the_host_callback_even_under_bypass() {
    for permission in [PermissionMode::Autonomous, PermissionMode::Bypass] {
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection_with_permissions(
            &selection(AgentChatMode::Ask),
            permission,
        )
        .unwrap()
        .append_arguments(&mut arguments);
        let settings: serde_json::Value = serde_json::from_str(&arguments[1]).unwrap();
        assert_eq!(settings["permissions"]["ask"], serde_json::json!(["*"]));
        assert!(
            arguments
                .windows(2)
                .any(|entry| entry[0] == "--permission-mode" && entry[1] == "manual")
        );
    }
}

#[test]
fn non_claude_and_malformed_selections_are_rejected() {
    let mut other = selection(AgentChatMode::Ask);
    other.provider = AgentChatProvider::Codex;
    assert_eq!(
        ClaudeTurnOptions::from_selection_with_permissions(&other, PermissionMode::AskEveryTime),
        Err(ClaudeTurnOptionsError::UnsupportedSelection)
    );
    let mut malformed = selection(AgentChatMode::Ask);
    malformed.model = "\0".into();
    assert_eq!(
        ClaudeTurnOptions::from_selection_with_permissions(
            &malformed,
            PermissionMode::AskEveryTime
        ),
        Err(ClaudeTurnOptionsError::InvalidModel)
    );
}

#[test]
fn appended_conversation_config_composes_with_the_mode_instruction() {
    let mut arguments = Vec::new();
    ClaudeTurnOptions::from_selection_with_permissions(
        &selection(AgentChatMode::Ask),
        PermissionMode::AskEveryTime,
    )
    .unwrap()
    .with_conversation_config(Some("Prefer terse replies.".into()), true, None, Vec::new())
    .append_arguments(&mut arguments);
    let append_index = arguments
        .iter()
        .position(|argument| argument == "--append-system-prompt")
        .unwrap();
    let appended = &arguments[append_index + 1];
    assert!(appended.contains("Answer and explain"));
    assert!(appended.contains("Prefer terse replies."));
    assert_eq!(
        arguments
            .iter()
            .filter(|argument| *argument == "--append-system-prompt")
            .count(),
        1
    );
    assert!(!arguments.contains(&"--system-prompt".to_string()));
}

#[test]
fn full_override_replaces_the_default_prompt_but_keeps_the_mode_instruction_appended() {
    let mut arguments = Vec::new();
    ClaudeTurnOptions::from_selection_with_permissions(
        &selection(AgentChatMode::Ask),
        PermissionMode::AskEveryTime,
    )
    .unwrap()
    .with_conversation_config(
        Some("You are a terse reviewer.".into()),
        false,
        None,
        Vec::new(),
    )
    .append_arguments(&mut arguments);
    assert!(arguments.windows(2).any(|entry| {
        entry[0] == "--append-system-prompt" && entry[1].contains("Answer and explain")
    }));
    assert!(
        arguments.windows(2).any(|entry| {
            entry[0] == "--system-prompt" && entry[1] == "You are a terse reviewer."
        })
    );
}

#[test]
fn max_turns_and_disallowed_tools_append_when_configured() {
    let mut arguments = Vec::new();
    ClaudeTurnOptions::from_selection_with_permissions(
        &selection(AgentChatMode::Agent),
        PermissionMode::AskEveryTime,
    )
    .unwrap()
    .with_conversation_config(
        None,
        false,
        Some(7),
        vec!["shell:rm".into(), "web:fetch".into()],
    )
    .append_arguments(&mut arguments);
    assert!(
        arguments
            .windows(2)
            .any(|entry| entry[0] == "--max-turns" && entry[1] == "7")
    );
    assert!(
        arguments
            .windows(2)
            .any(|entry| { entry[0] == "--disallowedTools" && entry[1] == "shell:rm,web:fetch" })
    );
}

#[test]
fn a_session_name_is_passed_only_when_the_conversation_has_one() {
    let named = |name: Option<&str>| {
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection(&selection(AgentChatMode::Agent))
            .unwrap()
            .with_session_name(name.map(str::to_owned))
            .append_arguments(&mut arguments);
        arguments
    };
    assert!(
        named(Some("spanish-storms"))
            .windows(2)
            .any(|entry| entry == ["--name", "spanish-storms"])
    );
    assert!(!named(None).iter().any(|argument| argument == "--name"));
}

#[test]
fn summary_turn_is_fresh_and_has_no_tools_or_persistence() {
    let mut arguments = Vec::new();
    ClaudeTurnOptions::summary("haiku")
        .unwrap()
        .append_arguments(&mut arguments);
    assert_eq!(
        arguments,
        [
            "--model",
            "haiku",
            "--safe-mode",
            "--permission-mode",
            "dontAsk",
            "--tools",
            "",
            "--max-turns",
            "1",
            "--no-session-persistence",
        ]
    );
}

fn selection(mode: AgentChatMode) -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Claude,
        model: "claude-sonnet".into(),
        effort: AgentChatEffort::High,
        mode,
    }
}

#[test]
fn thinking_setting_is_scoped_and_preserves_model_effort_and_permissions() {
    let base = ClaudeTurnOptions::from_selection(&selection(AgentChatMode::Agent)).unwrap();
    let mut ordinary = Vec::new();
    base.append_arguments(&mut ordinary);
    assert_eq!(ordinary[0], "--settings");
    let base_settings: serde_json::Value = serde_json::from_str(&ordinary[1]).unwrap();
    assert_eq!(
        base_settings["permissions"]["ask"],
        serde_json::json!(["*"])
    );
    assert_eq!(base_settings["sandbox"]["autoAllowBashIfSandboxed"], false);
    for enabled in [false, true] {
        let mut arguments = Vec::new();
        base.clone()
            .with_thinking_enabled(Some(enabled))
            .append_arguments(&mut arguments);
        assert_eq!(arguments[0], "--settings");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&arguments[1]).unwrap(),
            serde_json::json!({"alwaysThinkingEnabled": enabled, "permissions": {"ask": ["*"]}, "sandbox": {"autoAllowBashIfSandboxed": false}})
        );
        assert_eq!(&arguments[2..], &ordinary[2..]);
    }
}

#[test]
fn a_long_context_model_id_reaches_claude_unchanged() {
    for id in ["opus[1m]", "claude-fable-5-2[1m]"] {
        let mut selection = selection(AgentChatMode::Agent);
        selection.model = id.into();
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection(&selection)
            .unwrap()
            .append_arguments(&mut arguments);
        assert!(arguments.windows(2).any(|pair| pair == ["--model", id]));
    }
}

#[test]
fn a_default_sub_agent_model_reaches_claude_as_a_session_setting_only_when_it_is_chosen() {
    let settings = |subagents| {
        let mut arguments = Vec::new();
        ClaudeTurnOptions::from_selection(&selection(AgentChatMode::Agent))
            .unwrap()
            .with_subagent_model(subagents)
            .append_arguments(&mut arguments);
        serde_json::from_str::<serde_json::Value>(&arguments[1]).unwrap()
    };
    let choice = |effort| {
        Some(gent_types::SubagentModel {
            model: "haiku".into(),
            effort,
        })
    };
    assert!(settings(None).get("env").is_none());
    assert_eq!(
        settings(choice(None))["env"],
        serde_json::json!({"CLAUDE_CODE_SUBAGENT_MODEL": "haiku"})
    );
    assert_eq!(
        settings(choice(Some(AgentChatEffort::Low)))["env"],
        serde_json::json!({"CLAUDE_CODE_SUBAGENT_MODEL": "haiku", "CLAUDE_CODE_SUBAGENT_EFFORT": "low"})
    );
}
