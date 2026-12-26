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

use super::support::{
    admit, conversation, end, git, listed, prompt, record_end, repository, restore, start,
};
use super::{LaunchSnapshots, checkpoint_id};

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
fn prompts_waiting_to_join_a_turn_share_one_snapshot() {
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
    let commits = joining.each_ref().map(|prompt| filed(&ledger, prompt));
    assert_eq!(commits[0], commits[1]);
    assert!(
        joining
            .iter()
            .all(|prompt| !service.holds(&prompt.message.message_id))
    );
    let ordinals = joining.each_ref().map(|prompt| {
        listed(&ledger, &conversation)
            .iter()
            .find(|saved| {
                saved.turn_id.as_ref() == Some(&prompt.message.turn_id)
                    && saved.boundary == AgentChatCheckpointBoundary::TurnStart
            })
            .unwrap()
            .message_ordinal
    });
    assert_eq!(ordinals, [1, 2]);

    fs::write(root.join("main.rs"), "edited by the running turn\n").unwrap();
    let late = prompt(
        &ledger,
        &conversation,
        "late",
        AgentChatPromptDisposition::Queue,
    );
    crate::readiness_test_support::release(&ledger, &late);
    wait_until("the late prompt stayed held", || {
        !service.holds(&late.message.message_id)
    });
    assert_ne!(filed(&ledger, &late), commits[0]);
}

#[test]
fn a_prompt_that_starts_the_next_turn_is_captured_after_the_turn_before_it() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "turns", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let [second, third] = ["second", "third"].map(|key| {
        let queued = prompt(
            &ledger,
            &conversation,
            key,
            AgentChatPromptDisposition::Queue,
        );
        crate::readiness_test_support::release(&ledger, &queued);
        queued
    });
    end(&ledger, &first);

    let service = service(&ledger);
    let claimed = claim_when_ready(&service);
    assert_eq!(claimed.message.message_id, second.message.message_id);
    service
        .begin_launch(&second.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(&second.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    fs::write(root.join("main.rs"), "second\n").unwrap();
    end(&ledger, &second);
    wait_until("the third prompt stayed held", || {
        !service.holds(&third.message.message_id)
    });
    let commit = filed(&ledger, &third);
    assert_eq!(
        git(&root, &["show", &format!("{commit}:main.rs")]),
        "second\n"
    );
}

#[test]
fn a_turn_that_ends_during_a_shared_snapshot_leaves_the_later_prompts_to_their_own() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "ending", &root);
    let running = admit(&ledger, &conversation);
    start(&ledger, &running);
    let [second, third] = ["second", "third"].map(|key| {
        let queued = prompt(
            &ledger,
            &conversation,
            key,
            AgentChatPromptDisposition::Queue,
        );
        crate::readiness_test_support::release(&ledger, &queued);
        queued
    });
    let service = service(&ledger);
    let snapshot_waiting =
        crate::workspace_git_gate::occupancy::restore(&root.display().to_string());
    assert!(service.holds(&second.message.message_id));
    end(&ledger, &running);
    drop(snapshot_waiting);
    wait_until("the second prompt stayed held", || {
        !service.holds(&second.message.message_id)
    });
    filed(&ledger, &second);
    assert_eq!(start_commit(&ledger, &third), None);

    fs::write(root.join("main.rs"), "second\n").unwrap();
    wait_until("the third prompt stayed held", || {
        !service.holds(&third.message.message_id)
    });
    let commit = filed(&ledger, &third);
    assert_eq!(
        git(&root, &["show", &format!("{commit}:main.rs")]),
        "second\n"
    );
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

fn queue_two(
    ledger: &SqliteLedger,
    conversation: &gent_types::AgentChatConversationId,
) -> [AgentChatPromptSaved; 2] {
    ["second", "third"].map(|key| {
        let queued = prompt(ledger, conversation, key, AgentChatPromptDisposition::Queue);
        crate::readiness_test_support::release(ledger, &queued);
        queued
    })
}

fn files_at_start(
    ledger: &SqliteLedger,
    root: &std::path::Path,
    of: &AgentChatPromptSaved,
) -> String {
    let commit = filed(ledger, of);
    git(root, &["show", &format!("{commit}:main.rs")])
}

fn launch(service: &AgentChatPromptDispatchService<SqliteLedger>, prompt: &AgentChatPromptSaved) {
    let claimed = claim_when_ready(service);
    assert_eq!(claimed.message.message_id, prompt.message.message_id);
    let id = &prompt.message.message_id;
    service.begin_launch(id, "daemon", HostEpoch(1)).unwrap();
    service.confirm_started(id, "daemon", HostEpoch(1)).unwrap();
}

#[test]
fn prompts_the_turn_ends_without_taking_start_from_the_files_it_left() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "missed", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let [second, third] = queue_two(&ledger, &conversation);
    let service = service(&ledger);
    assert!(service.holds(&second.message.message_id));
    wait_until("the waiting prompts have no snapshot", || {
        start_commit(&ledger, &second).is_some() && start_commit(&ledger, &third).is_some()
    });
    fs::write(root.join("main.rs"), "first\n").unwrap();
    end(&ledger, &first);

    launch(&service, &second);
    assert_eq!(files_at_start(&ledger, &root, &second), "first\n");
    fs::write(root.join("main.rs"), "second\n").unwrap();
    end(&ledger, &second);
    launch(&service, &third);
    assert_eq!(files_at_start(&ledger, &root, &third), "second\n");
}

#[test]
fn only_a_prompt_that_joined_the_turn_keeps_the_snapshot_it_waited_with() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "returned", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let [joined, returned] = queue_two(&ledger, &conversation);
    let service = service(&ledger);
    for steered in [&joined, &returned] {
        wait_until("the joining prompt stayed held", || {
            !service.holds(&steered.message.message_id)
        });
        let claimed = ledger
            .claim_steered_agent_chat_prompt_for_turn(
                "daemon",
                HostEpoch(1),
                &first.run_id,
                &first.message.turn_id,
            )
            .unwrap()
            .unwrap();
        assert_eq!(claimed.message.message_id, steered.message.message_id);
        service
            .begin_launch(&steered.message.message_id, "daemon", HostEpoch(1))
            .unwrap();
        fs::write(root.join("main.rs"), "first\n").unwrap();
        if steered.message.message_id == joined.message.message_id {
            ledger
                .deliver_steered_agent_chat_prompt(
                    &joined.message.message_id,
                    "daemon",
                    HostEpoch(1),
                    &first.message.turn_id,
                )
                .unwrap();
        }
    }
    let shared = filed(&ledger, &joined);
    service
        .release_unstarted_launch(&returned.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    assert!(!service.holds(&returned.message.message_id));
    assert_eq!(filed(&ledger, &returned), shared);
    end(&ledger, &first);

    launch(&service, &returned);
    assert_eq!(files_at_start(&ledger, &root, &returned), "first\n");
    assert_eq!(filed(&ledger, &joined), shared);
}

fn service(ledger: &SqliteLedger) -> AgentChatPromptDispatchService<SqliteLedger> {
    AgentChatPromptDispatchService::new(ledger.clone(), AgentChatPromptDispatchAuthority::Approved)
        .observed_by(LaunchSnapshots::observer(ledger.clone()))
}

fn start_commit(ledger: &SqliteLedger, prompt: &AgentChatPromptSaved) -> Option<String> {
    let id = checkpoint_id(
        &prompt.message.turn_id,
        AgentChatCheckpointBoundary::TurnStart,
    );
    ledger.checkpoint_commit(&id).unwrap().flatten()
}

fn filed(ledger: &SqliteLedger, prompt: &AgentChatPromptSaved) -> String {
    wait_until("a prompt has no snapshot", || {
        start_commit(ledger, prompt).is_some()
    });
    start_commit(ledger, prompt).unwrap()
}

fn wait_until(failure: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "{failure}");
        std::thread::sleep(Duration::from_millis(10));
    }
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

#[test]
fn chats_waiting_in_one_folder_start_from_one_commit() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let waiting = ["one", "two", "three"].map(|key| {
        let conversation = conversation(&ledger, key, &root);
        let sent = ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(key.into()),
                receipt_id: ReceiptId(key.into()),
                host_epoch: HostEpoch(1),
                conversation_id: conversation,
                disposition: AgentChatPromptDisposition::Send,
                text: key.into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        crate::readiness_test_support::release(&ledger, &sent);
        sent
    });
    let service = service(&ledger);
    for _ in &waiting {
        let claimed = claim_when_ready(&service);
        service
            .begin_launch(&claimed.message.message_id, "daemon", HostEpoch(1))
            .unwrap();
    }
    let commits = waiting.each_ref().map(|sent| filed(&ledger, sent));
    assert!(
        commits.iter().all(|commit| *commit == commits[0]),
        "{commits:?}"
    );
}
