use std::time::Instant;

use gent_types::{
    AgentChatConversationId, AgentChatPromptDisposition::Send, AgentChatPromptSaved,
    AgentChatRunId, DurableTurnPhase,
};

use super::fake_cli::FakeClaudeDaemon;
use crate::provider_warm_pool::{WarmPoolRequest, WarmTarget};
use crate::public_driver_runtime::run_failure::RUN_FAILURE_NOTICE;

fn assert_first_turn_completes(
    daemon: &mut FakeClaudeDaemon,
    run: &AgentChatRunId,
    prompt: &AgentChatPromptSaved,
) {
    daemon.drive_until("first turn settles", |daemon| {
        daemon.phase(prompt).is_terminal()
    });
    let transcript = daemon.transcript(prompt);
    assert!(
        transcript
            .iter()
            .all(|event| !event.text.starts_with(RUN_FAILURE_NOTICE)),
        "{transcript:?}"
    );
    assert_eq!(daemon.phase(prompt), DurableTurnPhase::Completed);
    assert!(!daemon.bound_session(run).is_empty());
}

#[test]
fn a_first_turn_in_a_workspace_with_a_session_start_hook_binds_and_completes() {
    let mut daemon = FakeClaudeDaemon::start();
    daemon.run_session_start_hooks();
    let (conversation, run) = daemon.conversation("hooked");
    let prompt = daemon.prompt(&conversation, "hello", Send);
    assert_first_turn_completes(&mut daemon, &run, &prompt);
}

#[test]
fn a_warmed_session_start_hook_does_not_fail_the_adopting_first_turn() {
    let mut daemon = FakeClaudeDaemon::start();
    daemon.run_session_start_hooks();
    let (conversation, run) = daemon.conversation("hooked-warm");
    warm(&mut daemon, &conversation, &run);
    daemon.drive_until("warm process reports its hook", |daemon| {
        !daemon.launches().is_empty()
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    daemon.drive_until("warm frames are held", |_| true);
    let prompt = daemon.prompt(&conversation, "hello", Send);
    assert_first_turn_completes(&mut daemon, &run, &prompt);
    assert_eq!(daemon.launches().len(), 1);
}

fn warm(
    daemon: &mut FakeClaudeDaemon,
    conversation: &AgentChatConversationId,
    run: &AgentChatRunId,
) {
    daemon
        .router
        .tend_warm_pool(
            None,
            &WarmPoolRequest {
                now: Instant::now(),
                target: Some(WarmTarget {
                    conversation_id: conversation.0.clone(),
                    run_id: run.0.clone(),
                }),
            },
        )
        .unwrap();
}
