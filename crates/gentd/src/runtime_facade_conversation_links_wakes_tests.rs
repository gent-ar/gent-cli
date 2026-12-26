use gent_ports::{AgentChatPromptDispatchLedger, AgentChatPromptLedger, ConversationLinkLedger};
use gent_protocol::{AgentChatIntentFrame, conversation_links::LinkedConversationCreate};
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, DurableTurnPhase, HostEpoch, ReceiptId,
};

use crate::{
    api::RuntimeApi,
    runtime_facade::{
        RuntimeFacade,
        conversation_links_test_support::{child, facade, root, running},
    },
};

const EPOCH: HostEpoch = HostEpoch(1);

fn delegate(
    runtime: &RuntimeFacade,
    key: &str,
    parent: &AgentChatConversationId,
    wait_seconds: Option<u32>,
) -> AgentChatConversationId {
    let create = LinkedConversationCreate {
        prompt: Some("do the work".into()),
        wake_parent: wait_seconds.is_none(),
        wait_seconds,
        ..LinkedConversationCreate::new(
            AgentChatRequestId(format!("delegate-{key}")),
            ReceiptId(format!("delegate-receipt-{key}")),
            parent.clone(),
            key.into(),
        )
    };
    let replies = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateLinkedConversation(create))
        .unwrap();
    match replies.into_iter().next() {
        Some(AgentChatIntentFrame::LinkedConversationCreated {
            conversation_id,
            awaited,
            ..
        }) => {
            assert_eq!(awaited.is_some(), wait_seconds.is_some());
            conversation_id
        }
        _ => panic!("a delegated conversation must be created"),
    }
}

fn complete(runtime: &RuntimeFacade, conversation: &AgentChatConversationId) {
    let ledger = runtime.conversation_links().unwrap();
    let run = ledger
        .read_conversation_thread_state(&conversation.0)
        .unwrap()
        .unwrap()
        .run_id;
    for saved in ledger
        .read_awaiting_agent_chat_prompts(Some(&run), "", 128)
        .unwrap()
    {
        crate::readiness_test_support::release(ledger, &saved);
        ledger
            .claim_agent_chat_prompt_dispatch("daemon", EPOCH, AgentChatProvider::Claurst)
            .unwrap()
            .unwrap();
        let id = &saved.message.message_id;
        ledger
            .begin_agent_chat_prompt_launch(id, "daemon", EPOCH)
            .unwrap();
        ledger
            .confirm_agent_chat_prompt_started(id, "daemon", EPOCH)
            .unwrap();
        settle(runtime, id);
    }
}

fn settle(runtime: &RuntimeFacade, message_id: &str) {
    runtime
        .conversation_links()
        .unwrap()
        .settle_agent_chat_prompt_terminal(message_id, "daemon", EPOCH, DurableTurnPhase::Completed)
        .unwrap();
}

fn stop(runtime: &RuntimeFacade, conversation: &AgentChatConversationId) {
    let run_id = runtime.thread_state(conversation).unwrap().run_id;
    runtime
        .agent_chat_intent(AgentChatIntentFrame::Interrupt {
            request_id: AgentChatRequestId("stop".into()),
            receipt_id: ReceiptId("stop-receipt".into()),
            conversation_id: conversation.clone(),
            run_id: AgentChatRunId(run_id),
            expected_turn_id: None,
        })
        .unwrap();
}

fn wakes(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> Vec<(serde_json::Value, String)> {
    runtime
        .agent_chat_reads
        .as_ref()
        .unwrap()
        .transcript(&conversation.0, Some(0), 64)
        .unwrap()
        .events
        .into_iter()
        .filter_map(|event| {
            let origin = serde_json::to_value(event.origin?).unwrap();
            (origin["kind"] == "linkedCompletion").then_some((origin, event.text))
        })
        .collect()
}

#[tokio::test]
async fn an_idle_parent_starts_one_turn_when_every_delegated_chat_has_finished() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let one = delegate(&runtime, "one", &top, None);
    let two = delegate(&runtime, "two", &top, None);
    complete(&runtime, &one);
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top), []);
    complete(&runtime, &two);
    runtime.wake_delegators().unwrap();
    runtime.wake_delegators().unwrap();

    let woken = wakes(&runtime, &top);
    assert_eq!(woken.len(), 1);
    assert_eq!(
        woken[0].0,
        serde_json::json!({"kind": "linkedCompletion", "conversationIds": [one.0, two.0]})
    );
    assert!(woken[0].1.contains("gent_chat_wait"));
    assert!(runtime.thread_state(&top).unwrap().is_running());
}

#[tokio::test]
async fn a_blocking_run_that_times_out_still_reports_back_when_its_chat_finishes() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let slow = delegate(&runtime, "slow", &top, Some(0));
    complete(&runtime, &slow);
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top).len(), 1);
}

fn queue(runtime: &RuntimeFacade, conversation: &AgentChatConversationId) {
    let ledger = runtime.conversation_links().unwrap();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("reply".into()),
            receipt_id: ReceiptId("reply-receipt".into()),
            host_epoch: EPOCH,
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Queue,
            text: "which shape do you want?".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    crate::readiness_test_support::release(ledger, &saved);
}

fn join(runtime: &RuntimeFacade, conversation: &AgentChatConversationId) -> String {
    let ledger = runtime.conversation_links().unwrap();
    let state = runtime.thread_state(conversation).unwrap();
    let prompt = ledger
        .claim_steered_agent_chat_prompt_for_turn(
            "daemon",
            EPOCH,
            &AgentChatRunId(state.run_id),
            &state.turn_id.unwrap(),
        )
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(&prompt.message.message_id, "daemon", EPOCH)
        .unwrap();
    prompt.message.message_id
}

fn wait(
    runtime: &RuntimeFacade,
    from: &AgentChatConversationId,
    target: &AgentChatConversationId,
    timeout_seconds: u32,
) -> (bool, bool, Option<DurableTurnPhase>) {
    let replies = runtime
        .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId(ReceiptId::new().0),
            from_conversation_id: from.clone(),
            conversation_ids: vec![target.clone()],
            timeout_seconds,
        })
        .unwrap();
    match replies.as_slice() {
        [
            AgentChatIntentFrame::ConversationWaitSettled {
                results,
                timed_out,
                message_waiting,
                ..
            },
        ] => (*timed_out, *message_waiting, results[0].target.phase),
        _ => panic!("one wait result is returned"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_for_the_waiting_chat_ends_its_wait_and_the_child_still_reports_back() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    running(&runtime, &top, "top");
    let one = delegate(&runtime, "one", &top, None);

    queue(&runtime, &top);
    assert_eq!(
        wait(&runtime, &top, &one, 0),
        (true, false, Some(DurableTurnPhase::Active))
    );

    let (joining, waiter) = (runtime.clone(), top.clone());
    let sender = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        join(&joining, &waiter);
    });
    let started = std::time::Instant::now();
    let ended = wait(&runtime, &top, &one, 60);
    sender.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(ended, (false, true, Some(DurableTurnPhase::Active)));

    complete(&runtime, &one);
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_for_the_waiting_chat_ends_a_blocking_run_and_its_answer_comes_later() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    running(&runtime, &top, "top");
    queue(&runtime, &top);
    join(&runtime, &top);

    let started = std::time::Instant::now();
    let slow = delegate(&runtime, "slow", &top, Some(60));
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert!(runtime.thread_state(&slow).unwrap().is_running());

    complete(&runtime, &slow);
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top).len(), 1);
}

#[tokio::test]
async fn a_chat_that_took_a_message_into_its_running_turn_has_not_settled() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let one = child(&runtime, "one", &top, "one");
    let working = running(&runtime, &one, "one");
    let turn = runtime.thread_state(&one).unwrap().turn_id.unwrap();
    queue(&runtime, &one);
    let joined = join(&runtime, &one);
    runtime
        .conversation_links()
        .unwrap()
        .deliver_steered_agent_chat_prompt(&joined, "daemon", EPOCH, &turn)
        .unwrap();

    assert_eq!(
        wait(&runtime, &top, &one, 0),
        (true, false, Some(DurableTurnPhase::Active))
    );

    settle(&runtime, &working);
    assert_eq!(
        wait(&runtime, &top, &one, 0),
        (false, false, Some(DurableTurnPhase::Completed))
    );
}

#[tokio::test]
async fn an_answer_collected_by_a_wait_is_not_announced_again() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let one = delegate(&runtime, "one", &top, None);
    complete(&runtime, &one);
    runtime
        .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId("wait".into()),
            from_conversation_id: top.clone(),
            conversation_ids: vec![one],
            timeout_seconds: 0,
        })
        .unwrap();
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top), []);
}

#[tokio::test]
async fn stopping_the_parent_stops_its_delegated_chats_and_nothing_wakes_it() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    running(&runtime, &top, "top");
    let one = delegate(&runtime, "one", &top, None);
    assert!(runtime.thread_state(&one).unwrap().is_running());
    stop(&runtime, &top);
    runtime.wake_delegators().unwrap();
    assert!(!runtime.thread_state(&one).unwrap().is_running());
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top), []);
}

#[tokio::test]
async fn a_wait_does_not_end_while_its_target_waits_for_chats_of_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let middle = delegate(&runtime, "middle", &top, None);
    let leaf = delegate(&runtime, "leaf", &middle, None);
    complete(&runtime, &middle);
    let phase = || {
        let replies = runtime
            .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
                request_id: AgentChatRequestId(ReceiptId::new().0),
                from_conversation_id: top.clone(),
                conversation_ids: vec![middle.clone()],
                timeout_seconds: 0,
            })
            .unwrap();
        match replies.into_iter().next() {
            Some(AgentChatIntentFrame::ConversationWaitSettled { results, .. }) => {
                results[0].target.phase
            }
            _ => panic!("one wait result is returned"),
        }
    };
    assert_eq!(phase(), Some(DurableTurnPhase::Active));
    complete(&runtime, &leaf);
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &middle).len(), 1);
    assert_eq!(wakes(&runtime, &top), []);
    complete(&runtime, &middle);
    assert_eq!(phase(), Some(DurableTurnPhase::Completed));
}

#[tokio::test]
async fn stopping_an_idle_parent_stops_its_delegated_chats_and_nothing_wakes_it() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let turn = running(&runtime, &top, "top");
    let one = delegate(&runtime, "one", &top, None);
    settle(&runtime, &turn);
    assert!(!runtime.thread_state(&top).unwrap().is_running());
    assert!(runtime.thread_state(&one).unwrap().is_running());

    stop(&runtime, &top);

    assert!(!runtime.thread_state(&one).unwrap().is_running());
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top), []);
}

#[tokio::test]
async fn a_wake_that_was_delivered_or_failed_does_not_wake_the_loop_again() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let one = delegate(&runtime, "one", &top, None);
    complete(&runtime, &one);
    let ledger = runtime.conversation_links().unwrap();
    let commits = |act: &dyn Fn()| {
        let before = ledger.commit_count();
        act();
        ledger.commit_count() - before
    };
    assert!(commits(&|| runtime.wake_delegators().unwrap()) > 0);
    assert_eq!(commits(&|| runtime.wake_delegators().unwrap()), 0);

    let two = delegate(&runtime, "two", &top, None);
    complete(&runtime, &two);
    let other = rusqlite::Connection::open(directory.path().join("gent.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(commits(&|| assert!(runtime.wake_delegators().is_err())), 0);
    other.execute_batch("ROLLBACK").unwrap();
    runtime.wake_delegators().unwrap();
    assert_eq!(wakes(&runtime, &top).len(), 2);
    assert_eq!(commits(&|| runtime.wake_delegators().unwrap()), 0);
}
