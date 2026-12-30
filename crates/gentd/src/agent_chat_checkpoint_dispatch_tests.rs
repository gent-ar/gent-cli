use std::fs;

use gent_ports::{AgentChatPromptDispatchLedger, AgentChatPromptLedger};
use gent_runtime::{
    AgentChatPromptDispatchAuthority, AgentChatPromptDispatchResult, AgentChatPromptDispatchService,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatConversationId, AgentChatFileCheckpoint,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, HostEpoch, ReceiptId,
};

use super::LaunchCheckpoints;
use super::support::{
    admit, conversation, edit, end, listed, prompt, record_end, repository, restore, start,
};

fn service(ledger: &SqliteLedger) -> AgentChatPromptDispatchService<SqliteLedger> {
    AgentChatPromptDispatchService::new(ledger.clone(), AgentChatPromptDispatchAuthority::Approved)
        .observed_by(LaunchCheckpoints::observer(ledger.clone()))
}

fn claim(service: &AgentChatPromptDispatchService<SqliteLedger>) -> Box<AgentChatPromptSaved> {
    let AgentChatPromptDispatchResult::Claimed(prompt) = service
        .claim("daemon", HostEpoch(1), AgentChatProvider::Claude)
        .unwrap()
    else {
        panic!("the prompt did not launch at once");
    };
    prompt
}

fn launch(service: &AgentChatPromptDispatchService<SqliteLedger>, prompt: &AgentChatPromptSaved) {
    let id = &prompt.message.message_id;
    assert_eq!(claim(service).message.message_id, *id);
    service.begin_launch(id, "daemon", HostEpoch(1)).unwrap();
    service.confirm_started(id, "daemon", HostEpoch(1)).unwrap();
}

fn queue<const N: usize>(
    ledger: &SqliteLedger,
    conversation: &AgentChatConversationId,
    keys: [&str; N],
) -> [AgentChatPromptSaved; N] {
    keys.map(|key| {
        let queued = prompt(ledger, conversation, key, AgentChatPromptDisposition::Queue);
        crate::readiness_test_support::release(ledger, &queued);
        queued
    })
}

fn checkpoint(
    ledger: &SqliteLedger,
    prompt: &AgentChatPromptSaved,
    boundary: AgentChatCheckpointBoundary,
) -> AgentChatFileCheckpoint {
    let conversation = AgentChatConversationId(prompt.message.conversation_id.clone());
    listed(ledger, &conversation)
        .into_iter()
        .find(|saved| {
            saved.turn_id.as_ref() == Some(&prompt.message.turn_id) && saved.boundary == boundary
        })
        .unwrap()
}

#[test]
fn a_queued_prompt_starts_from_the_checkpoint_that_ends_the_turn_before_it() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "queue", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let [second] = queue(&ledger, &conversation, ["second"]);
    edit(&ledger, &first, &root, "main.rs", Some(b"first\n"));
    end(&ledger, &first);

    launch(&service(&ledger), &second);
    edit(&ledger, &second, &root, "main.rs", Some(b"second\n"));
    record_end(&ledger, &first, &root);
    end(&ledger, &second);
    record_end(&ledger, &second, &root);

    let first_end = checkpoint(&ledger, &first, AgentChatCheckpointBoundary::TurnEnd);
    assert_eq!(first_end.message_ordinal, 1);
    assert_eq!(first_end.changed_files.len(), 1);
    restore(&ledger, &conversation, &first_end, "first").unwrap();
    assert_eq!(fs::read_to_string(root.join("main.rs")).unwrap(), "first\n");
}

#[test]
fn a_prompt_that_joined_a_turn_is_rewound_to_the_files_it_joined_with() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "join", &root);
    let running = admit(&ledger, &conversation);
    start(&ledger, &running);
    edit(&ledger, &running, &root, "main.rs", Some(b"before\n"));
    let [joining] = queue(&ledger, &conversation, ["joining"]);
    let service = service(&ledger);
    service.launching(&joining.message.message_id);
    ledger
        .claim_steered_agent_chat_prompt_for_turn(
            "daemon",
            HostEpoch(1),
            &running.run_id,
            &running.message.turn_id,
        )
        .unwrap()
        .unwrap();
    service
        .begin_launch(&joining.message.message_id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .deliver_steered_agent_chat_prompt(
            &joining.message.message_id,
            "daemon",
            HostEpoch(1),
            &running.message.turn_id,
        )
        .unwrap();
    edit(&ledger, &running, &root, "main.rs", Some(b"after\n"));
    end(&ledger, &running);
    record_end(&ledger, &running, &root);

    let joined = checkpoint(&ledger, &joining, AgentChatCheckpointBoundary::TurnStart);
    assert_eq!(joined.changed_files.len(), 1);
    restore(&ledger, &conversation, &joined, "joined").unwrap();
    assert_eq!(
        fs::read_to_string(root.join("main.rs")).unwrap(),
        "before\n"
    );
}

#[test]
fn a_prompt_the_turn_ends_without_taking_starts_from_the_files_it_left() {
    let directory = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let (_repository, root) = repository();
    let conversation = conversation(&ledger, "missed", &root);
    let first = admit(&ledger, &conversation);
    start(&ledger, &first);
    let [second] = queue(&ledger, &conversation, ["second"]);
    let service = service(&ledger);
    service.launching(&second.message.message_id);
    edit(&ledger, &first, &root, "main.rs", Some(b"first\n"));
    end(&ledger, &first);

    launch(&service, &second);
    edit(&ledger, &second, &root, "main.rs", Some(b"second\n"));
    end(&ledger, &second);
    record_end(&ledger, &second, &root);
    let begin = checkpoint(&ledger, &second, AgentChatCheckpointBoundary::TurnStart);
    restore(&ledger, &conversation, &begin, "second").unwrap();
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

    let service = service(&ledger);
    let claimed = claim(&service);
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
    let claimed = claim(&service);
    assert_eq!(claimed.message.message_id, held.message.message_id);
    assert!(!service.holds_launches());
}
