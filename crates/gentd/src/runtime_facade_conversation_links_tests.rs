use gent_ports::{AgentChatPromptDispatchLedger, ConversationArtifactLedger};
use gent_protocol::{AgentChatIntentFrame, conversation_links::LinkedConversationCreate};
use gent_runtime::conversation_label_title::label_title;
use gent_types::{AgentChatRequestId, ConversationMessageDelivery, DurableTurnPhase, ReceiptId};

use super::{child, facade, facts, root, running, title};
use crate::api::RuntimeApi;

#[tokio::test]
async fn a_child_inherits_its_parents_workspace_and_selection_and_is_told_who_created_it() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", workspace.path());
    let planner = child(&runtime, "planner", &top, "the planner");
    let worker = child(&runtime, "worker", &planner, "the worker");

    let detail = runtime.agent_chat_reads.as_ref().unwrap();
    let inherited = detail.detail(&worker.0).unwrap().summary;
    let parent = detail.detail(&planner.0).unwrap().summary;
    assert_eq!(inherited.selection, parent.selection);
    assert_eq!(inherited.workspace_path, parent.workspace_path);
    assert_eq!(
        inherited.workspace_path,
        Some(
            std::fs::canonicalize(workspace.path())
                .unwrap()
                .display()
                .to_string()
        )
    );

    let created = &facts(&runtime, &planner)[1];
    assert_eq!(created["type"], "conversationCreated");
    assert_eq!(created["childConversationId"], worker.0.as_str());
    assert_eq!(created["label"], "the worker");
    assert_eq!(created["originToolUseId"], "tool-worker");

    let created_by = &facts(&runtime, &worker)[0];
    assert_eq!(created_by["type"], "createdByConversation");
    assert_eq!(created_by["parentConversationId"], planner.0.as_str());
    assert_eq!(created_by["label"], "the planner");
}

#[tokio::test]
async fn addressing_an_idle_conversation_queues_one_prompt_and_names_the_target() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "the worker");

    let delivered = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendToConversation {
            request_id: AgentChatRequestId("send-1".into()),
            receipt_id: ReceiptId("send-receipt-1".into()),
            from_conversation_id: top.clone(),
            target_conversation_id: worker.clone(),
            message: "start on the parser".into(),
        })
        .unwrap();
    let [
        AgentChatIntentFrame::ConversationMessageDelivered {
            delivery,
            message_id,
            ..
        },
    ] = delivered.as_slice()
    else {
        panic!("one delivery is returned")
    };
    assert_eq!(*delivery, ConversationMessageDelivery::Queued);
    assert!(!message_id.is_empty());

    let sent = facts(&runtime, &top).pop().unwrap();
    assert_eq!(sent["type"], "conversationMessageSent");
    assert_eq!(sent["targetConversationId"], worker.0.as_str());
    assert_eq!(sent["targetLabel"], "the worker");
    assert_eq!(sent["delivery"], "queued");
    assert_eq!(sent["preview"], "start on the parser");
}

#[tokio::test]
async fn addressing_a_working_conversation_queues_into_the_turn_without_interrupting_it() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "the worker");
    running(&runtime, &worker, "worker");

    let delivered = runtime
        .agent_chat_intent(AgentChatIntentFrame::SendToConversation {
            request_id: AgentChatRequestId("send-2".into()),
            receipt_id: ReceiptId("send-receipt-2".into()),
            from_conversation_id: top.clone(),
            target_conversation_id: worker.clone(),
            message: "also fix the lexer".into(),
        })
        .unwrap();
    assert!(matches!(
        delivered.as_slice(),
        [AgentChatIntentFrame::ConversationMessageDelivered { delivery, .. }]
            if *delivery == ConversationMessageDelivery::Steered
    ));
    assert_eq!(facts(&runtime, &top).pop().unwrap()["delivery"], "steered");
    let worker_facts = facts(&runtime, &worker);
    assert!(
        worker_facts
            .iter()
            .any(|fact| fact["type"] == "promptQueued")
    );
    assert!(
        !worker_facts
            .iter()
            .any(|fact| fact["type"] == "promptSteerRequested")
    );
}

#[tokio::test]
async fn a_bounded_wait_reports_an_honest_partial_result_rather_than_failing() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "the worker");
    running(&runtime, &worker, "worker");

    let settled = runtime
        .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId("wait-1".into()),
            from_conversation_id: top.clone(),
            conversation_ids: vec![worker.clone()],
            timeout_seconds: 0,
        })
        .unwrap();
    let [
        AgentChatIntentFrame::ConversationWaitSettled {
            results, timed_out, ..
        },
    ] = settled.as_slice()
    else {
        panic!("one wait result is returned")
    };
    assert!(timed_out);
    assert_eq!(results[0].target.conversation_id, worker.0);
    assert_eq!(results[0].target.label, "the worker");
    assert_eq!(results[0].target.phase, Some(DurableTurnPhase::Active));

    let fact = facts(&runtime, &top).pop().unwrap();
    assert_eq!(fact["type"], "conversationWaitSettled");
    assert_eq!(fact["timedOut"], true);
    assert_eq!(fact["targets"][0]["label"], "the worker");
}

#[tokio::test]
async fn a_settled_conversation_ends_the_wait_and_returns_its_last_reply() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "the worker");

    let settled = runtime
        .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId("wait-2".into()),
            from_conversation_id: top,
            conversation_ids: vec![worker],
            timeout_seconds: 5,
        })
        .unwrap();
    assert!(matches!(
        settled.as_slice(),
        [AgentChatIntentFrame::ConversationWaitSettled { results, timed_out, .. }]
            if !timed_out && results[0].target.is_settled()
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_ends_when_the_target_settles_rather_than_at_its_timeout() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "the worker");
    let prompt = running(&runtime, &worker, "worker");
    let ledger = runtime.conversation_links().unwrap().clone();
    let settler = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        ledger
            .settle_agent_chat_prompt_terminal(
                &prompt,
                "daemon",
                gent_types::HostEpoch(1),
                DurableTurnPhase::Completed,
            )
            .unwrap();
    });
    let started = std::time::Instant::now();
    let settled = runtime
        .agent_chat_intent(AgentChatIntentFrame::WaitForConversations {
            request_id: AgentChatRequestId("wait-3".into()),
            from_conversation_id: top,
            conversation_ids: vec![worker],
            timeout_seconds: 60,
        })
        .unwrap();
    settler.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert!(matches!(
        settled.as_slice(),
        [AgentChatIntentFrame::ConversationWaitSettled { results, timed_out, .. }]
            if !timed_out && results[0].target.phase == Some(DurableTurnPhase::Completed)
    ));
}

#[tokio::test]
async fn listing_a_thread_returns_the_parent_and_every_child_with_its_label() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let planner = child(&runtime, "planner", &top, "the planner");
    let worker = child(&runtime, "worker", &planner, "the worker");
    let reviewer = child(&runtime, "reviewer", &planner, "the reviewer");

    let listed = runtime
        .agent_chat_intent(AgentChatIntentFrame::ListLinkedConversations {
            request_id: AgentChatRequestId("list-1".into()),
            conversation_id: planner.clone(),
        })
        .unwrap();
    let [AgentChatIntentFrame::ConversationLinks { links, .. }] = listed.as_slice() else {
        panic!("one thread is returned")
    };
    let parent = links.parent.as_ref().unwrap();
    assert_eq!(parent.conversation_id, top.0);
    assert_eq!(parent.label, "the planner");
    assert_eq!(
        links
            .children
            .iter()
            .map(|child| (child.conversation_id.clone(), child.label.clone()))
            .collect::<Vec<_>>(),
        vec![
            (worker.0.clone(), "the worker".to_owned()),
            (reviewer.0.clone(), "the reviewer".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_child_created_with_a_label_is_titled_with_that_label() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let audit = child(&runtime, "audit", &top, "  Bounds audit  ");

    assert_eq!(title(&runtime, &audit).as_deref(), Some("Bounds audit"));
}

#[tokio::test]
async fn a_conversation_created_without_a_label_has_no_title() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());

    assert_eq!(title(&runtime, &top), None);
}

#[tokio::test]
async fn creating_a_child_leaves_the_parents_title_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    runtime
        .conversation_links()
        .unwrap()
        .create_conversation_artifact(
            &label_title(&top.0, "Map NLE", vec!["turn-1".into()], "seed".into()).unwrap(),
        )
        .unwrap();

    let audit = child(&runtime, "audit", &top, "Bounds audit");

    assert_eq!(title(&runtime, &top).as_deref(), Some("Map NLE"));
    assert_eq!(title(&runtime, &audit).as_deref(), Some("Bounds audit"));
}

fn spawn_and_wait(
    runtime: &crate::runtime_facade::RuntimeFacade,
    key: &str,
    parent: &gent_types::AgentChatConversationId,
    wait_seconds: u32,
) -> Result<Vec<AgentChatIntentFrame>, crate::agent_chat_intent_error::AgentChatIntentError> {
    runtime.agent_chat_intent(AgentChatIntentFrame::CreateLinkedConversation(
        LinkedConversationCreate {
            prompt: Some("do the work".into()),
            wait_seconds: Some(wait_seconds),
            ..LinkedConversationCreate::new(
                AgentChatRequestId(format!("spawn-{key}")),
                ReceiptId(format!("spawn-receipt-{key}")),
                parent.clone(),
                key.into(),
            )
        },
    ))
}

#[tokio::test]
async fn a_spawn_that_outlasts_its_timeout_says_so_and_adds_no_wait_row() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());

    let replies = spawn_and_wait(&runtime, "slow", &top, 0).unwrap();

    let [
        AgentChatIntentFrame::LinkedConversationCreated {
            awaited: Some(awaited),
            ..
        },
    ] = replies.as_slice()
    else {
        panic!("one awaited creation is returned")
    };
    assert!(awaited.timed_out);
    assert!(
        facts(&runtime, &top)
            .iter()
            .all(|fact| fact["type"] != "conversationWaitSettled")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_parent_interrupts_every_sub_agent_it_is_waiting_for() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    running(&runtime, &top, "top");
    let run_id = runtime.thread_state(&top).unwrap().run_id;

    let started = std::time::Instant::now();
    let children = std::thread::scope(|scope| {
        let waits = ["first", "second"].map(|key| {
            let (runtime, top) = (&runtime, &top);
            scope.spawn(move || spawn_and_wait(runtime, key, top, 120))
        });
        while facts(&runtime, &top)
            .iter()
            .filter(|fact| fact["type"] == "linkedConversationState")
            .count()
            < 2
        {
            assert!(started.elapsed() < std::time::Duration::from_secs(60));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        runtime
            .agent_chat_intent(AgentChatIntentFrame::Interrupt {
                request_id: AgentChatRequestId("stop-top".into()),
                receipt_id: ReceiptId("stop-top-receipt".into()),
                conversation_id: top.clone(),
                run_id: gent_types::AgentChatRunId(run_id.clone()),
                expected_turn_id: None,
            })
            .unwrap();
        waits.map(|wait| wait.join().unwrap().unwrap())
    });

    assert!(started.elapsed() < std::time::Duration::from_secs(90));
    for replies in children {
        let [
            AgentChatIntentFrame::LinkedConversationCreated {
                conversation_id,
                awaited: Some(awaited),
                ..
            },
        ] = replies.as_slice()
        else {
            panic!("one awaited creation is returned")
        };
        assert!(!awaited.timed_out);
        assert_ne!(
            awaited.result.target.phase,
            Some(DurableTurnPhase::Completed)
        );
        assert!(!runtime.thread_state(conversation_id).unwrap().is_running());
    }
}

#[tokio::test]
async fn chats_stop_nesting_at_three_levels() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let one = child(&runtime, "one", &top, "one");
    let two = child(&runtime, "two", &one, "two");
    let three = child(&runtime, "three", &two, "three");

    let refused = spawn_and_wait(&runtime, "four", &three, 0).unwrap_err();

    assert_eq!(refused.code, "conversationDepthExceeded");
}
