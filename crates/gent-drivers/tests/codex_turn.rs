use gent_drivers::codex_session::{CodexSessionConfig, CodexTurnOptions};
use gent_drivers::codex_turn::{CodexTurnDriver, CodexTurnEffect};
use gent_drivers::public_protocol::PublicWireFact;
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection,
    NormalizedLifecycleSignal, NormalizedProviderEvent, WorkPhase,
};
use serde_json::{Value, json};

fn config() -> CodexSessionConfig {
    CodexSessionConfig {
        working_directory: Some("/work".into()),
        resume_thread_id: None,
        turn_options: CodexTurnOptions::from_selection(
            &AgentChatSelection {
                provider: AgentChatProvider::Codex,
                model: "gpt-5.6".into(),
                effort: AgentChatEffort::Medium,
                mode: AgentChatMode::Agent,
            },
            Some("/work"),
        )
        .unwrap(),
        mcp_servers: None,
    }
}

fn frames(effects: &[CodexTurnEffect]) -> Vec<Value> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            CodexTurnEffect::Write(frame) => {
                let mut frame: Value = serde_json::from_slice(&frame[..frame.len() - 1]).ok()?;
                assert_eq!(frame["jsonrpc"], json!("2.0"));
                frame.as_object_mut()?.remove("jsonrpc");
                Some(frame)
            }
            CodexTurnEffect::Fact(_)
            | CodexTurnEffect::ControlRequest(_)
            | CodexTurnEffect::Steer(_)
            | CodexTurnEffect::Settings(_)
            | CodexTurnEffect::FilesEdited(_)
            | CodexTurnEffect::ProviderTurnStarted
            | CodexTurnEffect::SessionState { .. } => None,
        })
        .collect()
}

#[path = "codex_turn/background_commands.rs"]
mod background_commands;
#[path = "codex_turn/children.rs"]
mod children;
#[path = "codex_turn/control.rs"]
mod control;
#[path = "codex_turn/lifecycle.rs"]
mod lifecycle;
#[path = "codex_turn/prewarm.rs"]
mod prewarm;
#[path = "codex_turn/provider_turn.rs"]
mod provider_turn;
