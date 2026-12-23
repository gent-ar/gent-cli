use std::{
    fs,
    time::{Duration, Instant},
};

use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatQueuedPromptLedger,
};
use gent_runtime::{
    AgentChatPromptDispatchAuthority, AgentChatPromptDispatchResult, AgentChatPromptDispatchService,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId, HostEpoch, ReceiptId,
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
    let service = service(&ledger);
    let claimed = claim_when_ready(&service);
    assert_eq!(claimed.message.message_id, second.message.message_id);
    service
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
fn a_prompt_waits_unclaimed_until_its_snapshot_is_kept() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "join", &root);
    let running = admit(&ledger, &conversation);
    start(&ledger, &running);
    let joining = ["one", "two"].map(|key| {
        let prompt = prompt(
            &ledger,
            &conversation,
            key,
            AgentChatPromptDisposition::Queue,
        );
        crate::readiness_test_support::release(&ledger, &prompt);
        prompt
    });
    let service = service(&ledger);
    let snapshot_in_progress = super::recording(&conversation.0);
    let next = || {
        ledger
            .next_steered_agent_chat_prompt_for_turn(&running.run_id, &running.message.turn_id)
            .unwrap()
    };
    assert_eq!(next().as_ref(), Some(&joining[0].message.message_id));
    for _ in 0..20 {
        assert!(service.holds(&joining[0].message.message_id));
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(snapshot_in_progress);
    let deadline = Instant::now() + Duration::from_secs(20);
    while service.holds(&joining[0].message.message_id) {
        assert!(Instant::now() < deadline, "the snapshot never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
    let kept = |turn: &str| {
        listed(&ledger, &conversation)
            .iter()
            .any(|saved| saved.turn_id.as_deref() == Some(turn))
    };
    assert!(kept(&joining[0].message.turn_id));
    assert!(!kept(&joining[1].message.turn_id));
}

#[test]
fn a_prompt_taken_back_during_its_snapshot_leaves_no_checkpoint() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "back", &root);
    let running = admit(&ledger, &conversation);
    start(&ledger, &running);
    let joining = prompt(
        &ledger,
        &conversation,
        "joining",
        AgentChatPromptDisposition::Queue,
    );
    crate::readiness_test_support::release(&ledger, &joining);
    let service = service(&ledger);
    let restoring = crate::workspace_git_gate::occupancy::restore(&root.display().to_string());
    assert!(service.holds(&joining.message.message_id));
    ledger
        .cancel_queued_agent_chat_prompt(
            &ReceiptId("cancel".into()),
            HostEpoch(1),
            &conversation,
            &joining.message.message_id,
        )
        .unwrap();
    drop(restoring);
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(50));
        assert!(!service.holds(&joining.message.message_id));
        assert!(
            listed(&ledger, &conversation)
                .iter()
                .all(|saved| saved.turn_id.as_ref() != Some(&joining.message.turn_id))
        );
    }
}

fn service(ledger: &SqliteLedger) -> AgentChatPromptDispatchService<SqliteLedger> {
    AgentChatPromptDispatchService::new(ledger.clone(), AgentChatPromptDispatchAuthority::Approved)
        .observed_by(LaunchSnapshots::observer(ledger.clone()))
}

fn claim_when_ready(
    service: &AgentChatPromptDispatchService<SqliteLedger>,
) -> Box<AgentChatPromptSaved> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let AgentChatPromptDispatchResult::Claimed(prompt) = service
            .claim("daemon", HostEpoch(1), AgentChatProvider::Claude)
            .unwrap()
        {
            return prompt;
        }
        assert!(Instant::now() < deadline, "no prompt became ready");
        std::thread::sleep(Duration::from_millis(10));
    }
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

    let service = service(&ledger);
    let claimed = claim_when_ready(&service);
    assert_eq!(claimed.message.message_id, free.message.message_id);
    service
        .begin_launch(&free.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    let waiting = service
        .claim("daemon", HostEpoch(1), AgentChatProvider::Claude)
        .unwrap();
    assert_eq!(waiting, AgentChatPromptDispatchResult::Empty);
    assert!(service.holds_launches());

    drop(restoring);
    let claimed = claim_when_ready(&service);
    assert_eq!(claimed.message.message_id, held.message.message_id);
    assert!(!service.holds_launches());
}
