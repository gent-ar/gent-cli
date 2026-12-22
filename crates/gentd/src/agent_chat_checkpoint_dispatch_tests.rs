use std::fs;

use gent_ports::{AgentChatPromptDispatchLedger, AgentChatPromptLedger};
use gent_runtime::{
    AgentChatPromptDispatchAuthority, AgentChatPromptDispatchResult, AgentChatPromptDispatchService,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatProvider, AgentChatRequestId, HostEpoch, ReceiptId,
};

use super::LaunchSnapshots;
use super::support::{
    admit, conversation, end, listed, prompt, record_end, repository, restore, start,
};

#[test]
fn a_queued_prompt_starts_from_the_snapshot_that_ends_the_turn_before_it() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "queue", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let second = prompt(
        &ledger,
        &conversation,
        "second",
        AgentChatPromptDisposition::Queue,
    );
    fs::write(root.join("main.rs"), "first\n").unwrap();
    end(&ledger, &first);

    crate::readiness_test_support::release(&ledger, &second);
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), AgentChatProvider::Claude)
        .unwrap()
        .unwrap();
    AgentChatPromptDispatchService::new(ledger.clone(), AgentChatPromptDispatchAuthority::Approved)
        .observed_by(LaunchSnapshots::observer(ledger.clone()))
        .begin_launch(&second.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    fs::write(root.join("main.rs"), "second\n").unwrap();
    record_end(&ledger, &first, &root);

    let checkpoints = listed(&ledger, &conversation);
    let of = |turn: &str, boundary| {
        checkpoints
            .iter()
            .find(|checkpoint| {
                checkpoint.turn_id.as_deref() == Some(turn) && checkpoint.boundary == boundary
            })
            .cloned()
            .unwrap_or_else(|| panic!("{turn} has no {boundary:?} checkpoint"))
    };
    let first_end = of(&first.message.turn_id, AgentChatCheckpointBoundary::TurnEnd);
    of(
        &second.message.turn_id,
        AgentChatCheckpointBoundary::TurnStart,
    );
    assert_eq!(first_end.message_ordinal, 1);

    ledger
        .confirm_agent_chat_prompt_started(&second.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    end(&ledger, &second);
    record_end(&ledger, &second, &root);
    restore(&ledger, &conversation, &first_end, "first").unwrap();
    assert_eq!(fs::read_to_string(root.join("main.rs")).unwrap(), "first\n");
}

#[test]
fn a_launch_into_a_folder_being_restored_is_held_while_other_chats_launch() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let [held_folder, free_folder] = [repository(), repository()];
    let held = conversation(&ledger, "held", &held_folder.1);
    let free = conversation(&ledger, "free", &free_folder.1);
    let held = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("unadmitted".into()),
            receipt_id: ReceiptId("unadmitted".into()),
            host_epoch: HostEpoch(1),
            conversation_id: held,
            disposition: AgentChatPromptDisposition::Send,
            text: "created by Gentd during the restore".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    crate::readiness_test_support::release(&ledger, &held);
    let free = admit(&ledger, &free);
    crate::readiness_test_support::release(&ledger, &free);
    let restoring =
        crate::workspace_git_gate::occupancy::restore(&held_folder.1.display().to_string());

    let (launched, on_launched) = std::sync::mpsc::channel();
    let service = AgentChatPromptDispatchService::new(
        ledger.clone(),
        AgentChatPromptDispatchAuthority::Approved,
    )
    .observed_by(LaunchSnapshots::observer(ledger));
    let drive = service.clone();
    std::thread::spawn(move || {
        loop {
            let claimed = drive
                .claim_excluding_runs("daemon", HostEpoch(1), AgentChatProvider::Claude, &[])
                .unwrap();
            let AgentChatPromptDispatchResult::Claimed(prompt) = claimed else {
                launched.send(None).unwrap();
                return;
            };
            drive
                .begin_launch(&prompt.message.message_id, "daemon", HostEpoch(1))
                .unwrap();
            launched.send(Some(prompt.message.message_id)).unwrap();
        }
    });
    let next = || on_launched.recv_timeout(std::time::Duration::from_secs(20));
    assert_eq!(next(), Ok(Some(free.message.message_id)));
    assert_eq!(next(), Ok(None));
    assert!(service.holds_launches());

    drop(restoring);
    let released = service
        .claim_excluding_runs("daemon", HostEpoch(1), AgentChatProvider::Claude, &[])
        .unwrap();
    let AgentChatPromptDispatchResult::Claimed(prompt) = released else {
        panic!("the held prompt was not released");
    };
    assert_eq!(prompt.message.message_id, held.message.message_id);
    assert!(!service.holds_launches());
}
