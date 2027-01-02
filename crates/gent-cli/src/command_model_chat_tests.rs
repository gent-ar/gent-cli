use clap::Parser;

use super::{Args, CommandLine};
use crate::chat_cli::ChatCommand;

#[test]
fn selection_switch_parses_clear_context_without_losing_the_selected_model() {
    let args = Args::try_parse_from([
        "gent",
        "chat",
        "switch",
        "--conversation-id",
        "conversation-1",
        "--parent-run-id",
        "run-1",
        "--provider",
        "gent",
        "--model",
        "claurst-main",
        "--effort",
        "low",
        "--mode",
        "agent",
        "--context",
        "clear",
    ])
    .unwrap();
    let Some(CommandLine::Chat {
        action: ChatCommand::Switch(value),
    }) = args.command
    else {
        panic!("expected selection switch");
    };
    assert!(matches!(
        value.selection.provider,
        Some(crate::chat_cli::Provider::Gent)
    ));
    assert_eq!(value.selection.model.as_deref(), Some("claurst-main"));
    assert!(matches!(
        value.selection.effort,
        Some(gent_types::AgentChatEffort::Low)
    ));
    assert!(matches!(
        value.selection.mode,
        Some(crate::chat_cli::Mode::Agent)
    ));
    assert!(matches!(
        value.context,
        crate::chat_cli::switch::Context::Clear
    ));
}

#[test]
fn fork_parses_a_context_preserving_provider_change() {
    let args = Args::try_parse_from([
        "gent",
        "chat",
        "fork",
        "--conversation-id",
        "conversation-1",
        "--parent-run-id",
        "run-1",
        "--provider",
        "codex",
        "--model",
        "gpt-5.6",
    ])
    .unwrap();
    assert!(matches!(
        args.command,
        Some(CommandLine::Chat {
            action: ChatCommand::Fork(_)
        })
    ));
}

#[test]
fn create_without_a_choice_leaves_the_default_to_gentd() {
    let args = Args::try_parse_from(["gent", "chat", "create"]).unwrap();
    let Some(CommandLine::Chat {
        action: ChatCommand::Create(value),
    }) = args.command
    else {
        panic!("expected conversation creation");
    };
    assert!(value.selection.request().is_empty());
    assert!(Args::try_parse_from(["gent", "chat", "create", "--provider", "codex"]).is_ok());
    assert!(Args::try_parse_from(["gent", "chat", "create", "--mode", "ask"]).is_ok());
}

#[test]
fn interrupt_defaults_to_the_current_run_of_the_conversation() {
    assert!(
        Args::try_parse_from([
            "gent",
            "chat",
            "interrupt",
            "--conversation-id",
            "conversation-1",
        ])
        .is_ok()
    );
    let args = Args::try_parse_from([
        "gent",
        "chat",
        "interrupt",
        "--conversation-id",
        "conversation-1",
        "--run-id",
        "run-1",
    ])
    .unwrap();
    assert!(matches!(
        args.command,
        Some(CommandLine::Chat {
            action: ChatCommand::Interrupt(_)
        })
    ));
}

#[test]
fn archive_parses_into_one_archive_conversation_frame() {
    let args = Args::try_parse_from([
        "gent",
        "chat",
        "archive",
        "--conversation-id",
        "conversation-1",
        "--receipt-id",
        "receipt-1",
    ])
    .unwrap();
    let Some(CommandLine::Chat { action, .. }) = args.command else {
        panic!("archive must parse as a chat command");
    };
    assert!(matches!(
        crate::chat_cli::frame(action).unwrap(),
        gent_protocol::AgentChatIntentFrame::ArchiveConversation { conversation_id, receipt_id, .. }
            if conversation_id.0 == "conversation-1" && receipt_id.0 == "receipt-1"
    ));
}

#[test]
fn rename_parses_into_one_rename_frame_and_no_title_clears_it() {
    let parse = |extra: &[&str]| {
        let mut argv = vec![
            "gent",
            "chat",
            "rename",
            "--conversation-id",
            "conversation-1",
        ];
        argv.extend_from_slice(extra);
        let Some(CommandLine::Chat { action, .. }) = Args::try_parse_from(argv).unwrap().command
        else {
            panic!("rename must parse as a chat command");
        };
        crate::chat_cli::frame(action).unwrap()
    };
    assert!(matches!(
        parse(&["--title", "Bounds audit"]),
        gent_protocol::AgentChatIntentFrame::RenameConversation(rename)
            if rename.conversation_id.0 == "conversation-1"
                && rename.title.as_deref() == Some("Bounds audit")
    ));
    assert!(matches!(
        parse(&[]),
        gent_protocol::AgentChatIntentFrame::RenameConversation(rename) if rename.title.is_none()
    ));
}

#[test]
fn carry_over_parses_into_one_frame_for_its_source() {
    let Some(CommandLine::Chat { action, .. }) = Args::try_parse_from([
        "gent",
        "chat",
        "carry-over",
        "--conversation-id",
        "conversation-1",
        "--receipt-id",
        "receipt-1",
    ])
    .unwrap()
    .command
    else {
        panic!("carry-over must parse as a chat command");
    };
    assert!(matches!(
        crate::chat_cli::frame(action).unwrap(),
        gent_protocol::AgentChatIntentFrame::CarryOverOpenTasks(carry)
            if carry.source_conversation_id.0 == "conversation-1"
                && carry.receipt_id.0 == "receipt-1"
    ));
}
