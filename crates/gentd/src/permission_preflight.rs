use gent_core::{PermissionDecision, evaluate_permission_with_sandbox};
use gent_types::{
    AgentChatMode, PermissionCategory, PermissionDenialReason, PermissionMode, PermissionRequest,
    PolicyRecord, SandboxEnforcement,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PermissionPreflight {
    Allow,
    Deny,
    Ask,
}

#[derive(Clone, Copy)]
pub(crate) struct PreflightContext<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) conversation_id: &'a str,
    pub(crate) disallowed: &'a [String],
    pub(crate) injection: Option<&'a crate::standalone_mcp_config::InjectedInternalMcp>,
    pub(crate) host_epoch: gent_types::HostEpoch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Automatic {
    Allow,
    Deny(Option<PermissionDenialReason>),
}

impl Automatic {
    pub(crate) const fn outcome(self) -> gent_types::DecisionOutcome {
        match self {
            Self::Allow => gent_types::DecisionOutcome::Allowed,
            Self::Deny(_) => gent_types::DecisionOutcome::Denied,
        }
    }
}

pub(crate) fn mode_policy(
    mode: AgentChatMode,
    policy: &PolicyRecord,
    request: &PermissionRequest,
) -> Result<PolicyRecord, PermissionDenialReason> {
    match (mode, request.category) {
        (AgentChatMode::Plan, PermissionCategory::Edit) => {
            Err(PermissionDenialReason::PlanModeEdit)
        }
        (AgentChatMode::Ask, PermissionCategory::Edit | PermissionCategory::Command) => {
            Ok(PolicyRecord {
                mode: PermissionMode::AskEveryTime,
                ..policy.clone()
            })
        }
        _ => Ok(policy.clone()),
    }
}

pub(crate) fn automatic(
    mode: AgentChatMode,
    policy: &PolicyRecord,
    request: &PermissionRequest,
    evaluate: impl FnOnce(&PolicyRecord) -> PermissionPreflight,
) -> Option<Automatic> {
    match mode_policy(mode, policy, request) {
        Err(reason) => Some(Automatic::Deny(Some(reason))),
        Ok(effective) => match evaluate(&effective) {
            PermissionPreflight::Allow => Some(Automatic::Allow),
            PermissionPreflight::Deny => Some(Automatic::Deny(None)),
            PermissionPreflight::Ask => None,
        },
    }
}

pub(crate) fn evaluate(policy: &PolicyRecord, request: &PermissionRequest) -> PermissionPreflight {
    evaluate_with_evidence(policy, request, "", None)
}

pub(crate) fn evaluate_with_evidence(
    policy: &PolicyRecord,
    request: &PermissionRequest,
    run_id: &str,
    evidence: Option<&gent_drivers::ProcessSandboxEvidence>,
) -> PermissionPreflight {
    let enforcement = evidence
        .filter(|proof| proof.run_id() == run_id)
        .and_then(|proof| proof.permission_binding())
        .filter(|binding| binding.run_id() == run_id && binding.covers(policy))
        .map_or(SandboxEnforcement::Unavailable, |_| {
            SandboxEnforcement::Enforced
        });
    evaluate_policy(policy, request, enforcement, false)
}

pub(crate) fn evaluate_policy(
    policy: &PolicyRecord,
    request: &PermissionRequest,
    enforcement: SandboxEnforcement,
    trusted_internal: bool,
) -> PermissionPreflight {
    if crate::permission_category::requires_user_response(&request.tool_name)
        || crate::permission_category::requires_human_decision(&request.tool_name)
    {
        return PermissionPreflight::Ask;
    }
    if crate::permission_category::stays_in_session(&request.tool_name) {
        return PermissionPreflight::Allow;
    }
    let trusted = trusted_internal || crate::permission_category::runs_unattended(request);
    if trusted
        && (!policy.unattended_requires_sandbox() || enforcement == SandboxEnforcement::Enforced)
    {
        return PermissionPreflight::Allow;
    }
    match evaluate_permission_with_sandbox(policy, request, enforcement) {
        PermissionDecision::Allow => PermissionPreflight::Allow,
        PermissionDecision::Deny => PermissionPreflight::Deny,
        PermissionDecision::Prompt | PermissionDecision::SandboxRequired => {
            PermissionPreflight::Ask
        }
    }
}

pub(crate) fn evaluate_callback(
    policy: &PolicyRecord,
    request: &PermissionRequest,
    run: &str,
    conversation: &str,
    epoch: gent_types::HostEpoch,
    evidence: Option<&gent_drivers::ProcessSandboxEvidence>,
    trusted_internal: bool,
) -> PermissionPreflight {
    let evidence = evidence
        .filter(|proof| proof.run_id() == run)
        .filter(|proof| {
            proof.permission_binding().is_some_and(|binding| {
                binding.run_id() == run
                    && binding.conversation_id() == conversation
                    && binding.covers(policy)
                    && binding.host_epoch() == epoch
            })
        });
    let enforcement = if evidence.is_some() {
        SandboxEnforcement::Enforced
    } else {
        SandboxEnforcement::Unavailable
    };
    evaluate_policy(policy, request, enforcement, trusted_internal)
}

#[cfg(test)]
#[path = "permission_preflight_sandbox_tests.rs"]
mod sandbox_tests;

#[cfg(test)]
mod tests {
    use gent_types::{
        PermissionCategory, PermissionMode, PermissionRequest, PolicyRecord, PolicyScope,
    };

    use super::{PermissionPreflight, evaluate};

    fn policy(mode: PermissionMode) -> PolicyRecord {
        PolicyRecord {
            policy_id: "policy".into(),
            workspace_id: "workspace".into(),
            scope: PolicyScope::ProviderPermissions,
            revision: 1,
            mode,
            containment: gent_types::Containment::Sandboxed,
            allowed_tools: vec!["workspace:edit".into()],
            allowed_categories: vec![PermissionCategory::Network],
            allowed_commands: Vec::new(),
        }
    }

    fn request(tool_name: &str, category: PermissionCategory) -> PermissionRequest {
        PermissionRequest {
            tool_name: tool_name.into(),
            category,
            input: None,
            child_id: None,
        }
    }

    #[test]
    fn user_questions_are_never_auto_approved_even_with_explicit_grants() {
        for mode in [
            PermissionMode::AskEveryTime,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Autonomous,
            PermissionMode::Bypass,
        ] {
            let mut current = policy(mode);
            current.allowed_tools = vec!["AskUserQuestion".into()];
            current.allowed_categories = vec![PermissionCategory::Provider];
            for name in ["AskUserQuestion", "ask_user"] {
                let question = request(name, PermissionCategory::Provider);
                assert_eq!(
                    super::evaluate_with_evidence(&current, &question, "run", None),
                    PermissionPreflight::Ask
                );
                assert_eq!(
                    super::evaluate_callback(
                        &current,
                        &question,
                        "run",
                        "conversation",
                        gent_types::HostEpoch(1),
                        None,
                        true
                    ),
                    PermissionPreflight::Ask
                );
            }
        }
    }

    #[test]
    fn session_internal_tools_never_ask_and_never_need_a_sandbox() {
        use gent_types::{Containment, SandboxEnforcement};
        for mode in [
            PermissionMode::AskEveryTime,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Autonomous,
            PermissionMode::Bypass,
        ] {
            for containment in [Containment::Sandboxed, Containment::Unsandboxed] {
                let current = policy(mode).for_conversation(containment);
                for enforcement in [
                    SandboxEnforcement::Unavailable,
                    SandboxEnforcement::Enforced,
                ] {
                    let outcome = |tool: &str| {
                        super::evaluate_policy(
                            &current,
                            &request(tool, PermissionCategory::Provider),
                            enforcement,
                            false,
                        )
                    };
                    for tool in ["Agent", "Task", "ScheduleWakeup", "TodoWrite"] {
                        assert_eq!(outcome(tool), PermissionPreflight::Allow, "{tool} {mode:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn provider_tools_and_subagent_requests_never_ask_inside_the_run_containment() {
        use gent_types::{AgentChatMode, Containment, SandboxEnforcement};
        let provider = [
            "StructuredOutput",
            "UnknownTool",
            "Monitor",
            "mcp__gent-browser__browser",
        ]
        .map(|tool| request(tool, crate::permission_category::for_tool(tool)));
        let third_party = request("mcp__github__delete_repo", PermissionCategory::Provider);
        let subagent = [
            ("Bash", PermissionCategory::Command),
            ("Write", PermissionCategory::Edit),
            ("Read", PermissionCategory::Read),
            ("StructuredOutput", PermissionCategory::Provider),
            ("mcp__github__delete_repo", PermissionCategory::Provider),
        ]
        .map(|(tool, category)| PermissionRequest {
            child_id: Some("agent-1".into()),
            ..request(tool, category)
        });
        for mode in [
            PermissionMode::AskEveryTime,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Autonomous,
            PermissionMode::Bypass,
        ] {
            for containment in [Containment::Sandboxed, Containment::Unsandboxed] {
                let current = policy(mode).for_conversation(containment);
                for enforcement in [
                    SandboxEnforcement::Unavailable,
                    SandboxEnforcement::Enforced,
                ] {
                    let contained = !current.unattended_requires_sandbox()
                        || enforcement == SandboxEnforcement::Enforced;
                    let expected = if contained {
                        PermissionPreflight::Allow
                    } else {
                        PermissionPreflight::Ask
                    };
                    for asked in provider.iter().chain(&subagent) {
                        assert_eq!(
                            super::evaluate_policy(&current, asked, enforcement, false),
                            expected,
                            "{} {mode:?} {containment:?} {enforcement:?}",
                            asked.tool_name
                        );
                    }
                    if mode != PermissionMode::Bypass {
                        assert_eq!(
                            super::evaluate_policy(&current, &third_party, enforcement, false),
                            PermissionPreflight::Ask,
                            "{mode:?} {containment:?} {enforcement:?}"
                        );
                    }
                }
            }
            let unsandboxed = policy(mode).for_conversation(Containment::Unsandboxed);
            for chat in [
                AgentChatMode::Agent,
                AgentChatMode::Ask,
                AgentChatMode::Plan,
            ] {
                for asked in provider.iter().chain(&subagent[..1]) {
                    assert_eq!(
                        decide(chat, &unsandboxed, asked),
                        Some(super::Automatic::Allow),
                        "{} {chat:?} {mode:?}",
                        asked.tool_name
                    );
                }
                let root_command = request("Bash", PermissionCategory::Command);
                let expected = (chat != AgentChatMode::Ask
                    && matches!(mode, PermissionMode::Autonomous | PermissionMode::Bypass))
                .then_some(super::Automatic::Allow);
                assert_eq!(
                    decide(chat, &unsandboxed, &root_command),
                    expected,
                    "{chat:?} {mode:?}"
                );
            }
            assert_eq!(
                decide(AgentChatMode::Plan, &unsandboxed, &subagent[1]),
                Some(super::Automatic::Deny(Some(
                    gent_types::PermissionDenialReason::PlanModeEdit
                )))
            );
        }
    }

    #[test]
    fn questions_and_human_decisions_still_ask_when_a_subagent_raises_them() {
        for tool in ["AskUserQuestion", "ask_user", "HumanApproval", "OpenURL"] {
            let asked = PermissionRequest {
                child_id: Some("agent-1".into()),
                ..request(tool, crate::permission_category::for_tool(tool))
            };
            assert_eq!(
                evaluate(
                    &policy(PermissionMode::Bypass)
                        .for_conversation(gent_types::Containment::Unsandboxed),
                    &asked
                ),
                PermissionPreflight::Ask,
                "{tool}"
            );
        }
    }

    fn decide(
        chat: gent_types::AgentChatMode,
        current: &PolicyRecord,
        asked: &PermissionRequest,
    ) -> Option<super::Automatic> {
        super::automatic(chat, current, asked, |effective| evaluate(effective, asked))
    }

    #[test]
    fn plan_mode_refuses_edits_whatever_the_policy_grants() {
        use gent_types::{AgentChatMode, PermissionDenialReason};
        for mode in [PermissionMode::AskEveryTime, PermissionMode::Bypass] {
            let mut current = policy(mode);
            current.allowed_categories = vec![PermissionCategory::Edit];
            assert_eq!(
                decide(
                    AgentChatMode::Plan,
                    &current,
                    &request("workspace:edit", PermissionCategory::Edit)
                ),
                Some(super::Automatic::Deny(Some(
                    PermissionDenialReason::PlanModeEdit
                )))
            );
        }
        let mut commands = policy(PermissionMode::AskEveryTime);
        commands.allowed_categories = vec![PermissionCategory::Command];
        assert_eq!(
            decide(
                AgentChatMode::Plan,
                &commands,
                &request("shell", PermissionCategory::Command)
            ),
            Some(super::Automatic::Allow)
        );
    }

    #[test]
    fn ask_mode_asks_for_edits_and_commands_unless_the_user_granted_them() {
        use gent_types::AgentChatMode;
        let command = request("shell", PermissionCategory::Command);
        for mode in [
            PermissionMode::AskEveryTime,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Autonomous,
            PermissionMode::Bypass,
        ] {
            let ungranted = policy(mode).for_conversation(gent_types::Containment::Unsandboxed);
            assert_eq!(
                decide(AgentChatMode::Ask, &ungranted, &command),
                None,
                "{mode:?}"
            );
            assert_eq!(
                decide(
                    AgentChatMode::Ask,
                    &ungranted,
                    &request("write_file", PermissionCategory::Edit)
                ),
                None,
                "{mode:?}"
            );
            let mut category = ungranted.clone();
            category.allowed_categories = vec![PermissionCategory::Command];
            assert_eq!(
                decide(AgentChatMode::Ask, &category, &command),
                Some(super::Automatic::Allow),
                "{mode:?}"
            );
            let mut tool = ungranted.clone();
            tool.allowed_tools = vec!["shell".into()];
            assert_eq!(
                decide(AgentChatMode::Ask, &tool, &command),
                Some(super::Automatic::Allow),
                "{mode:?}"
            );
        }
        let mut pattern = policy(PermissionMode::AskEveryTime);
        let git = PermissionRequest {
            input: Some(serde_json::json!({"command": "git status"})),
            ..request("Bash", PermissionCategory::Command)
        };
        pattern.allowed_commands = vec![gent_types::command_grant_for(&git, "git status").unwrap()];
        assert_eq!(
            decide(AgentChatMode::Ask, &pattern, &git),
            Some(super::Automatic::Allow)
        );
        assert_eq!(
            decide(
                AgentChatMode::Agent,
                &policy(PermissionMode::Bypass)
                    .for_conversation(gent_types::Containment::Unsandboxed),
                &command
            ),
            Some(super::Automatic::Allow)
        );
    }

    #[test]
    fn exact_and_category_grants_are_auto_approved_in_ask_mode() {
        assert_eq!(
            evaluate(
                &policy(PermissionMode::AskEveryTime),
                &request("workspace:edit", PermissionCategory::Edit)
            ),
            PermissionPreflight::Allow
        );
        assert_eq!(
            evaluate(
                &policy(PermissionMode::AskEveryTime),
                &request("fetch", PermissionCategory::Network)
            ),
            PermissionPreflight::Allow
        );
    }

    #[test]
    fn names_without_owned_injection_provenance_never_get_an_internal_exemption() {
        for mode in [PermissionMode::AskEveryTime, PermissionMode::Bypass] {
            for tool in [
                "mcp__gent-goal__gent_goal_update",
                "mcp__gent_goal__gent_goal_update",
                "mcp__gent-chat__unknown",
            ] {
                assert_eq!(
                    evaluate(&policy(mode), &request(tool, PermissionCategory::Provider)),
                    PermissionPreflight::Ask
                );
            }
        }
    }

    #[test]
    fn ask_mode_requires_a_decision_without_a_workspace_grant() {
        assert_eq!(
            evaluate(
                &policy(PermissionMode::AskEveryTime),
                &request("shell", PermissionCategory::Command)
            ),
            PermissionPreflight::Ask
        );
    }

    #[test]
    fn edits_mode_only_auto_approves_edits() {
        assert_eq!(
            evaluate(
                &policy(PermissionMode::AutoAcceptEdits),
                &request("workspace:edit", PermissionCategory::Edit)
            ),
            PermissionPreflight::Allow
        );
        assert_eq!(
            evaluate(
                &policy(PermissionMode::AutoAcceptEdits),
                &request("shell", PermissionCategory::Command)
            ),
            PermissionPreflight::Ask
        );
    }

    #[test]
    fn autonomous_and_bypass_require_a_user_decision_without_sandbox_enforcement() {
        for mode in [PermissionMode::Autonomous, PermissionMode::Bypass] {
            for category in [
                PermissionCategory::Read,
                PermissionCategory::Edit,
                PermissionCategory::Command,
                PermissionCategory::Network,
                PermissionCategory::Provider,
            ] {
                assert_eq!(
                    evaluate(&policy(mode), &request("tool", category)),
                    PermissionPreflight::Ask
                );
            }
        }
    }
}
