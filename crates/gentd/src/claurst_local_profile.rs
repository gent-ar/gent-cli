use gent_types::{AgentChatEffort, AgentChatMode};
use serde_json::json;

use crate::local_model_catalog::{LocalAgentProfile, LocalModelRecord, ReasoningEfforts};

#[cfg(not(windows))]
const COMPACT_TOOLS: [&str; 6] = ["Glob", "Grep", "Read", "Edit", "Write", "Bash"];
#[cfg(windows)]
const COMPACT_TOOLS: [&str; 7] = [
    "Glob",
    "Grep",
    "Read",
    "Edit",
    "Write",
    "Bash",
    "PowerShell",
];
const COMPACT_GUIDANCE: &str = "\
- Work step by step with tools until you can answer; do not stop after one tool call if the answer needs more.
- Never describe what a file or project does without reading it. To explain a project: 1) Glob \"**/*\" to list files, 2) Read README.md, 3) Read the main source files, 4) only then answer.
- Never guess file types, extensions, or paths. If a tool finds nothing or fails, fix the input and try again.
- For Edit, old_string must appear exactly once: include the whole line or neighbouring lines.
- Do not use tools for questions you can answer from the conversation.
- After a tool returns, write what it found in your reply. When asked for files, list the file names.";
const BYTES_PER_TOKEN: usize = 3;
const TURN_RESERVE_TOKENS: u32 = 1_024;

pub(super) fn template_kwargs(
    model: &LocalModelRecord,
    effort: AgentChatEffort,
    mode: AgentChatMode,
) -> String {
    let tools = (model.agent_profile == LocalAgentProfile::Compact).then(|| match mode {
        AgentChatMode::Ask => COMPACT_TOOLS.to_vec(),
        AgentChatMode::Agent => COMPACT_TOOLS
            .into_iter()
            .chain(["Agent", "monitor"])
            .collect(),
        AgentChatMode::Plan => COMPACT_TOOLS
            .into_iter()
            .filter(|tool| !matches!(*tool, "Edit" | "Write"))
            .chain(["Agent", "monitor"])
            .collect(),
    });
    let mut kwargs =
        json!({ "gent_instructions": instructions(model, effort, mode, tools.as_deref()) });
    if let Some(tools) = tools {
        kwargs["gent_tools"] = json!(tools);
    }
    kwargs.to_string()
}

pub(super) fn history_input_bytes(model: &LocalModelRecord, effort: AgentChatEffort) -> usize {
    let overhead = match model.agent_profile {
        LocalAgentProfile::Compact => 2_400,
        LocalAgentProfile::Full => 8_200,
    };
    let available = model
        .context_tokens
        .saturating_sub(overhead + local_max_tokens(effort) + TURN_RESERVE_TOKENS);
    usize::try_from(available)
        .unwrap_or(usize::MAX)
        .saturating_mul(BYTES_PER_TOKEN)
        .clamp(8 * 1024, 512 * 1024)
}

fn instructions(
    model: &LocalModelRecord,
    effort: AgentChatEffort,
    mode: AgentChatMode,
    tools: Option<&[&str]>,
) -> String {
    let guidance = tools
        .map(|tools| format!("\nTools: {}.\n{COMPACT_GUIDANCE}", tools.join(", ")))
        .unwrap_or_default();
    format!(
        "{}{guidance}{}",
        mode_instruction(mode),
        reasoning_instruction(model, effort)
    )
}

fn mode_instruction(mode: AgentChatMode) -> &'static str {
    match mode {
        AgentChatMode::Ask => {
            "Answer and explain. Read files when that helps. Do not change files or run commands unless the user asks you to; Gent asks the user before each change."
        }
        AgentChatMode::Plan => {
            "Research as needed with any tool, including shell commands and sub-agents; Gent asks the user when a tool needs approval. Do not edit project files. Then reply with a concrete plan."
        }
        AgentChatMode::Agent => {
            "You are Gent, a local coding agent working in the user's project directory. Use the available tools when needed. Request permission before actions that require it."
        }
    }
}

fn reasoning_instruction(model: &LocalModelRecord, effort: AgentChatEffort) -> &'static str {
    if model.reasoning_efforts.is_none() {
        return "";
    }
    match effort {
        AgentChatEffort::Low | AgentChatEffort::Medium => {
            "\n\nAnswer directly without a separate thinking phase."
        }
        AgentChatEffort::High
        | AgentChatEffort::XHigh
        | AgentChatEffort::Max
        | AgentChatEffort::Ultra => {
            "\n\nReason carefully, then always finish with a direct answer or completed action."
        }
    }
}

pub(super) fn reasoning_arguments(
    model: &LocalModelRecord,
    effort: AgentChatEffort,
) -> Vec<String> {
    let Some(levels) = &model.reasoning_efforts else {
        return Vec::new();
    };
    match effort {
        AgentChatEffort::Low | AgentChatEffort::Medium => vec![
            "--reasoning".into(),
            "off".into(),
            "--reasoning-budget".into(),
            "0".into(),
        ],
        AgentChatEffort::High
        | AgentChatEffort::XHigh
        | AgentChatEffort::Max
        | AgentChatEffort::Ultra => vec![
            "--reasoning".into(),
            "on".into(),
            "--reasoning-effort".into(),
            reasoning_level(levels, effort).into(),
            "--reasoning-budget".into(),
            reasoning_budget(effort).to_string(),
            "--reasoning-budget-message".into(),
            "Reasoning budget reached. Finish with a direct answer now.".into(),
        ],
    }
}

fn reasoning_level(levels: &ReasoningEfforts, effort: AgentChatEffort) -> &str {
    match effort {
        AgentChatEffort::Low | AgentChatEffort::Medium | AgentChatEffort::High => &levels.high,
        AgentChatEffort::XHigh => &levels.xhigh,
        AgentChatEffort::Max => &levels.max,
        AgentChatEffort::Ultra => &levels.ultra,
    }
}

const fn reasoning_budget(effort: AgentChatEffort) -> u32 {
    match effort {
        AgentChatEffort::Low | AgentChatEffort::Medium => 0,
        AgentChatEffort::High => 1_024,
        AgentChatEffort::XHigh => 1_536,
        AgentChatEffort::Max => 2_048,
        AgentChatEffort::Ultra => 3_072,
    }
}

pub(super) fn local_max_tokens(effort: AgentChatEffort) -> u32 {
    match effort {
        AgentChatEffort::Low => 2_048,
        AgentChatEffort::Medium => 4_096,
        AgentChatEffort::High => 8_192,
        AgentChatEffort::XHigh => 12_288,
        AgentChatEffort::Max => 16_384,
        AgentChatEffort::Ultra => 24_576,
    }
}
