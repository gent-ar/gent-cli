use std::path::{Path, PathBuf};

use gent_testkit::host_absolute_path;

use super::{ClaurstLocalRuntimePlan, ClaurstLocalRuntimePlanError, ClaurstLocalRuntimeRequest};
use crate::local_model_catalog::LocalModelCatalog;

const MODEL: &str = "/opt/gent/models/qwen3-1-7b-q4-k-m/qwen3-1-7b-q4-k-m.gguf";
const TEMPLATE: &str = "/opt/gent/claurst/.claurst/templates/qwen3-tool-use.jinja";

pub(super) fn request() -> ClaurstLocalRuntimeRequest {
    ClaurstLocalRuntimeRequest {
        claurst_executable: host_absolute_path("/opt/gent/bin/claurst"),
        llama_server_executable: host_absolute_path("/opt/gent/bin/llama-server"),
        model_path: host_absolute_path(MODEL),
        claurst_home: host_absolute_path("/opt/gent/claurst"),
        effort: gent_types::AgentChatEffort::Medium,
        mode: gent_types::AgentChatMode::Agent,
        permission_mode: gent_types::PermissionMode::AskEveryTime,
        mcp_servers: Vec::new(),
    }
}

#[test]
fn builds_an_isolated_llama_cpp_acp_plan_for_the_curated_model() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let plan = ClaurstLocalRuntimePlan::build(
        request(),
        catalog.model("qwen3-8b-q4-k-m").unwrap(),
        18_080,
    )
    .unwrap();

    assert_eq!(plan.model_path, host_absolute_path(MODEL));
    assert_eq!(plan.server_url, "http://127.0.0.1:18080");
    assert_eq!(
        plan.settings_path,
        host_absolute_path("/opt/gent/claurst/.claurst/settings.json")
    );
    let settings: serde_json::Value = serde_json::from_str(&plan.settings_json).unwrap();
    assert_eq!(settings["provider"], "llama-cpp");
    assert_eq!(settings["config"]["provider"], "llama-cpp");
    assert_eq!(settings["config"]["model"], "llama-cpp/qwen3-8b-q4-k-m");
    assert_eq!(settings["config"]["mcp_servers"], serde_json::json!([]));
    assert_eq!(settings["config"]["permission_mode"], "default");
    assert_eq!(settings["config"]["max_tokens"], 4096);
    assert!(settings["config"]["custom_system_prompt"].is_null());
    assert!(
        kwargs(&plan)["gent_instructions"]
            .as_str()
            .unwrap()
            .contains("without a separate thinking phase")
    );
    assert!(kwargs(&plan).get("gent_tools").is_none());
    assert_eq!(settings["config"]["enable_all_mcp_servers"], false);
    assert_eq!(
        settings["config"]["provider_configs"],
        serde_json::json!({})
    );
    assert_eq!(settings["providers"]["llama-cpp"], serde_json::json!({}));
    assert_eq!(
        plan.llama_server.arguments,
        vec![
            "-m",
            &host_absolute_path(MODEL).display().to_string(),
            "--host",
            "127.0.0.1",
            "--port",
            "18080",
            "--jinja",
            "--ctx-size",
            "32768",
            "--cache-type-k",
            "q8_0",
            "--cache-type-v",
            "q8_0",
            "--parallel",
            "1",
            "--reasoning",
            "off",
            "--reasoning-budget",
            "0",
            "--chat-template-file",
            &plan
                .chat_template_path
                .as_ref()
                .unwrap()
                .display()
                .to_string(),
            "--chat-template-kwargs",
            &kwargs(&plan).to_string(),
        ]
    );
    assert_eq!(plan.chat_template_path, Some(host_absolute_path(TEMPLATE)));
    assert!(
        plan.chat_template_contents
            .as_deref()
            .is_some_and(|template| template.contains("gent_tools"))
    );
    assert_eq!(plan.history_input_bytes, 58_344);
    assert_eq!(plan.claurst_acp.arguments, ["acp"]);
    assert_eq!(
        plan.claurst_acp.environment.get("LLAMA_CPP_HOST"),
        Some(&"http://127.0.0.1:18080".to_string())
    );
    assert_eq!(
        plan.claurst_acp.environment.get("HOME").map(Path::new),
        Some(host_absolute_path("/opt/gent/claurst").as_path())
    );
    assert_eq!(
        plan.claurst_acp
            .environment
            .get("CLAURST_HOME")
            .map(Path::new),
        Some(host_absolute_path("/opt/gent/claurst/.claurst").as_path())
    );
}

#[path = "claurst_permission_settings_tests.rs"]
mod permission_settings;

#[test]
fn embeds_stdio_mcp_servers_in_claurst_settings() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let mut request = request();
    request.mcp_servers = vec![serde_json::json!({
        "name": "filesystem",
        "command": "npx",
        "args": ["-y", "@modelcontextprotocol/server-filesystem"],
        "env": {"TOKEN": "secret"}
    })];
    let plan =
        ClaurstLocalRuntimePlan::build(request, catalog.model("qwen3-8b-q4-k-m").unwrap(), 18_080)
            .unwrap();
    let settings: serde_json::Value = serde_json::from_str(&plan.settings_json).unwrap();
    assert_eq!(
        settings["config"]["mcp_servers"],
        serde_json::json!([{
            "name": "filesystem",
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem"],
            "env": {"TOKEN": "secret"}
        }])
    );
}

#[test]
fn rejects_relative_paths_before_any_effect() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let mut invalid = request();
    invalid.model_path = PathBuf::from("models");
    assert_eq!(
        ClaurstLocalRuntimePlan::build(invalid, catalog.models().first().unwrap(), 18_080),
        Err(ClaurstLocalRuntimePlanError::RelativePath("model file"))
    );
}

#[test]
fn materializes_plan_mode_as_a_local_model_instruction() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let mut request = request();
    request.mode = gent_types::AgentChatMode::Plan;
    let plan =
        ClaurstLocalRuntimePlan::build(request, catalog.models().first().unwrap(), 18_080).unwrap();
    let instructions = kwargs(&plan)["gent_instructions"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(instructions.contains("concrete plan"));
    assert!(instructions.contains("shell commands and sub-agents"));
    assert!(instructions.contains("Do not edit project files"));
}

#[test]
fn compact_catalog_profile_exposes_core_tools_and_delegation_in_agent_mode() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let plan = ClaurstLocalRuntimePlan::build(
        request(),
        catalog.model("qwen3-1-7b-q4-k-m").unwrap(),
        18_080,
    )
    .unwrap();
    let kwargs = kwargs(&plan);
    assert_eq!(
        kwargs["gent_tools"],
        if cfg!(windows) {
            serde_json::json!([
                "Glob",
                "Grep",
                "Read",
                "Edit",
                "Write",
                "Bash",
                "PowerShell",
                "Agent",
                "monitor"
            ])
        } else {
            serde_json::json!([
                "Glob", "Grep", "Read", "Edit", "Write", "Bash", "Agent", "monitor"
            ])
        }
    );
    assert!(
        kwargs["gent_instructions"]
            .as_str()
            .unwrap()
            .contains("old_string must appear exactly once")
    );
    assert_eq!(plan.history_input_bytes, 75_744);
    let hermes = ClaurstLocalRuntimePlan::build(
        request(),
        catalog.model("hermes-3-llama-3-1-8b-q4-k-m").unwrap(),
        18_080,
    )
    .unwrap();
    assert!(
        !hermes
            .llama_server
            .arguments
            .contains(&"--chat-template-kwargs".to_owned())
    );
}

#[test]
fn compact_catalog_profile_offers_change_tools_in_ask_and_commands_without_edits_in_plan() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let shells: &[&str] = if cfg!(windows) {
        &["Bash", "PowerShell"]
    } else {
        &["Bash"]
    };
    for (mode, expected) in [
        (
            gent_types::AgentChatMode::Ask,
            ["Glob", "Grep", "Read", "Edit", "Write"]
                .iter()
                .chain(shells)
                .copied()
                .collect::<Vec<_>>(),
        ),
        (
            gent_types::AgentChatMode::Plan,
            ["Glob", "Grep", "Read"]
                .iter()
                .chain(shells)
                .chain(&["Agent", "monitor"])
                .copied()
                .collect(),
        ),
    ] {
        let mut request = request();
        request.mode = mode;
        let plan = ClaurstLocalRuntimePlan::build(
            request,
            catalog.model("qwen3-1-7b-q4-k-m").unwrap(),
            18_080,
        )
        .unwrap();
        let kwargs = kwargs(&plan);
        assert_eq!(
            kwargs["gent_tools"],
            serde_json::json!(expected),
            "{mode:?}"
        );
        assert!(
            kwargs["gent_instructions"]
                .as_str()
                .unwrap()
                .contains(&format!("Tools: {}.", expected.join(", "))),
            "{mode:?}"
        );
    }
}

fn kwargs(plan: &ClaurstLocalRuntimePlan) -> serde_json::Value {
    let arguments = &plan.llama_server.arguments;
    let index = arguments
        .iter()
        .position(|argument| argument == "--chat-template-kwargs")
        .unwrap();
    serde_json::from_str(&arguments[index + 1]).unwrap()
}

#[test]
fn maps_high_effort_to_qwen_thinking_with_a_bounded_response_budget() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let mut request = request();
    request.effort = gent_types::AgentChatEffort::High;
    let plan =
        ClaurstLocalRuntimePlan::build(request, catalog.models().first().unwrap(), 18_080).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&plan.settings_json).unwrap();
    assert_eq!(settings["config"]["max_tokens"], 8192);
    assert!(
        kwargs(&plan)["gent_instructions"]
            .as_str()
            .unwrap()
            .contains("always finish with a direct answer")
    );
    assert!(
        plan.llama_server
            .arguments
            .windows(2)
            .any(|arguments| { arguments == ["--reasoning".to_owned(), "on".to_owned()] })
    );
    assert!(
        plan.llama_server
            .arguments
            .windows(2)
            .any(|arguments| { arguments == ["--reasoning-effort".to_owned(), "high".to_owned()] })
    );
    assert!(
        plan.llama_server
            .arguments
            .windows(2)
            .any(|arguments| { arguments == ["--reasoning-budget".to_owned(), "1024".to_owned()] })
    );
}

#[test]
fn llama_context_size_comes_from_the_selected_catalog_entry() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let mut model = catalog.model("qwen3-1-7b-q4-k-m").unwrap().clone();
    model.context_tokens = 16_384;
    let plan = ClaurstLocalRuntimePlan::build(request(), &model, 18_080).unwrap();
    assert!(
        plan.llama_server
            .arguments
            .windows(2)
            .any(|pair| pair == ["--ctx-size", "16384"])
    );
}

#[test]
fn only_a_runtime_with_the_chat_server_selects_gents_guidance_style() {
    let catalog = LocalModelCatalog::shipped().unwrap();
    let style = |name: &str| {
        let mut request = request();
        request.mcp_servers = vec![serde_json::json!({"name": name, "command": "gent"})];
        let model = catalog.model("qwen3-8b-q4-k-m").unwrap();
        let plan = ClaurstLocalRuntimePlan::build(request, model, 18_080).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&plan.settings_json).unwrap();
        settings["config"]["output_style"].clone()
    };
    assert_eq!(style("gent-chat"), super::guidance::STYLE);
    assert_eq!(style("filesystem"), serde_json::Value::Null);
    let contents = super::guidance::style_contents();
    let prompt = contents.lines().skip(2).collect::<Vec<_>>().join("\n");
    assert!(prompt.contains("gent_chat_run") && prompt.contains("gent_chat_history"));
}
