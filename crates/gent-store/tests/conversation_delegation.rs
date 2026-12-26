use gent_ports::{AgentChatArchiveLedger, ConversationDelegationLedger, Ledger};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatPromptDisposition, ConversationActivityFact, HostEpoch,
    ReceiptId, TurnPhase, TurnTerminalCause,
};

#[allow(dead_code)]
#[path = "support/delegation.rs"]
mod support;

use support::{EPOCH, arm, conversation, end, id, lease, link, prompt_turn, record, scope, start};

fn woken(ledger: &SqliteLedger) -> Vec<(String, Vec<String>)> {
    ledger
        .due_conversation_wakes()
        .unwrap()
        .into_iter()
        .map(|wake| {
            (
                wake.parent_conversation_id,
                wake.settled
                    .into_iter()
                    .map(|child| child.conversation_id)
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn siblings_started_in_one_turn_wake_their_parent_once_when_the_last_one_settles() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    for child in ["one", "two"] {
        link(&ledger, "top", child, "turn-a");
        arm(&ledger, child);
    }
    link(&ledger, "top", "other", "turn-b");
    arm(&ledger, "other");
    assert_eq!(woken(&ledger), []);
    let turns = ["one", "two", "other"].map(|child| (child, prompt_turn(&ledger, child)));
    end(&ledger, "one", &turns[0].1, TurnPhase::Ready, None);
    assert_eq!(woken(&ledger), []);
    end(&ledger, "two", &turns[1].1, TurnPhase::Failed, None);

    let due = ledger.due_conversation_wakes().unwrap();
    assert_eq!(woken(&ledger), [(id("top"), vec![id("one"), id("two")])]);
    let saved = ledger
        .submit_conversation_wake(&due[0], EPOCH)
        .unwrap()
        .unwrap();
    assert_eq!(saved.disposition, AgentChatPromptDisposition::Send);
    assert!(
        saved
            .message
            .text
            .contains("\"one\" (conversation-one): completed")
    );
    assert!(
        saved
            .message
            .text
            .contains("\"two\" (conversation-two): failed")
    );
    assert_eq!(woken(&ledger), []);
    assert_eq!(
        ledger.submit_conversation_wake(&due[0], EPOCH).unwrap(),
        None
    );
    assert_eq!(
        ledger.halt_idle_conversation(&id("top")).unwrap(),
        [id("other")]
    );
}

#[test]
fn a_child_that_waits_for_its_own_children_has_not_settled() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    link(&ledger, "top", "middle", "turn-a");
    arm(&ledger, "middle");
    let middle = prompt_turn(&ledger, "middle");
    link(&ledger, "middle", "leaf", &middle);
    arm(&ledger, "leaf");
    let leaf = prompt_turn(&ledger, "leaf");
    end(&ledger, "middle", &middle, TurnPhase::Ready, None);
    assert_eq!(woken(&ledger), []);
    end(&ledger, "leaf", &leaf, TurnPhase::Ready, None);
    assert_eq!(woken(&ledger), [(id("middle"), vec![id("leaf")])]);
}

#[test]
fn a_running_parent_is_told_through_its_queue() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    let top = prompt_turn(&ledger, "top");
    link(&ledger, "top", "one", &top);
    arm(&ledger, "one");
    let one = prompt_turn(&ledger, "one");
    end(&ledger, "one", &one, TurnPhase::Ready, None);
    let due = ledger.due_conversation_wakes().unwrap();
    let saved = ledger
        .submit_conversation_wake(&due[0], EPOCH)
        .unwrap()
        .unwrap();
    assert_eq!(saved.disposition, AgentChatPromptDisposition::Queue);
}

#[test]
fn a_halted_parent_takes_every_chat_below_it_down_and_is_never_woken() {
    for phase in [TurnPhase::Interrupted, TurnPhase::Failed] {
        let ledger = SqliteLedger::in_memory().unwrap();
        conversation(&ledger, "top", 1);
        let top = prompt_turn(&ledger, "top");
        link(&ledger, "top", "middle", &top);
        arm(&ledger, "middle");
        let middle = prompt_turn(&ledger, "middle");
        link(&ledger, "middle", "leaf", &middle);
        arm(&ledger, "leaf");
        prompt_turn(&ledger, "leaf");
        end(&ledger, "middle", &middle, TurnPhase::Ready, None);
        assert_eq!(ledger.take_halted_delegations().unwrap(), [""; 0]);

        end(&ledger, "top", &top, phase, None);

        let mut halted = ledger.take_halted_delegations().unwrap();
        halted.sort();
        assert_eq!(halted, [id("leaf"), id("middle")]);
        assert_eq!(woken(&ledger), []);
        assert_eq!(ledger.halt_idle_conversation(&id("top")).unwrap(), [""; 0]);
    }
}

#[test]
fn send_now_leaves_the_delegated_chats_working() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    let top = prompt_turn(&ledger, "top");
    link(&ledger, "top", "one", &top);
    arm(&ledger, "one");
    end(
        &ledger,
        "top",
        &top,
        TurnPhase::Interrupted,
        Some(TurnTerminalCause::Steered),
    );
    assert_eq!(ledger.take_halted_delegations().unwrap(), [""; 0]);
    assert!(!settled(&ledger, "top"));
}

#[test]
fn a_parent_stopped_after_a_wake_came_due_is_not_woken() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    let top = prompt_turn(&ledger, "top");
    link(&ledger, "top", "one", &top);
    arm(&ledger, "one");
    let one = prompt_turn(&ledger, "one");
    end(&ledger, "one", &one, TurnPhase::Ready, None);
    let due = ledger.due_conversation_wakes().unwrap();
    end(&ledger, "top", &top, TurnPhase::Interrupted, None);
    assert_eq!(
        ledger.submit_conversation_wake(&due[0], EPOCH).unwrap(),
        None
    );
}

#[test]
fn collecting_an_answer_or_archiving_the_parent_cancels_the_wake() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    for child in ["one", "two"] {
        link(&ledger, "top", child, &format!("turn-{child}"));
        arm(&ledger, child);
        let turn = prompt_turn(&ledger, child);
        end(&ledger, child, &turn, TurnPhase::Ready, None);
    }
    ledger
        .disarm_conversation_wakes(&id("two"), &[&id("one")])
        .unwrap();
    assert_eq!(woken(&ledger)[0].1.len(), 2);
    ledger
        .disarm_conversation_wakes(&id("top"), &[&id("one")])
        .unwrap();
    assert_eq!(woken(&ledger), [(id("top"), vec![id("two")])]);
    let due = ledger.due_conversation_wakes().unwrap();
    ledger
        .archive_agent_chat_conversation(
            &ReceiptId("archive".into()),
            EPOCH,
            &AgentChatConversationId(id("top")),
        )
        .unwrap();
    assert_eq!(
        ledger.submit_conversation_wake(&due[0], EPOCH).unwrap(),
        None
    );
    assert_eq!(woken(&ledger), []);
}

fn settled(ledger: &SqliteLedger, name: &str) -> bool {
    ledger
        .conversations_settled(&[AgentChatConversationId(id(name))])
        .unwrap()
}

fn restart(ledger: &SqliteLedger) -> HostEpoch {
    ledger.close_ingress(EPOCH).unwrap();
    ledger.fence_and_open(EPOCH).unwrap().epoch
}

#[test]
fn a_restart_settles_the_chats_it_cut_and_still_wakes_their_parent_once() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    let top = prompt_turn(&ledger, "top");
    for (child, turn) in [("one", "turn-a"), ("two", "turn-b")] {
        link(&ledger, "top", child, turn);
        arm(&ledger, child);
        prompt_turn(&ledger, child);
        start(&ledger, child);
    }
    assert_eq!(woken(&ledger), []);
    let epoch = restart(&ledger);
    lease(&ledger, "top", epoch.0);
    record(
        &ledger,
        "top",
        &top,
        epoch.0,
        vec![ConversationActivityFact::Terminal {
            scope: scope("top", &top, epoch.0),
            phase: TurnPhase::Interrupted,
            cause: Some(TurnTerminalCause::GentdRestarted),
        }],
    );

    assert_eq!(ledger.take_halted_delegations().unwrap(), [""; 0]);
    assert!(!settled(&ledger, "top"));
    let due = ledger.due_conversation_wakes().unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].settled.len(), 2);
    let saved = ledger
        .submit_conversation_wake(&due[0], epoch)
        .unwrap()
        .unwrap();
    assert!(
        saved
            .message
            .text
            .contains("\"one\" (conversation-one): interrupted")
    );
    assert_eq!(woken(&ledger), []);
    assert_eq!(ledger.halt_idle_conversation(&id("top")).unwrap(), [""; 0]);
}

#[test]
fn halting_an_idle_parent_forgets_its_wakes_and_names_every_chat_below_it() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    link(&ledger, "top", "middle", "turn-a");
    link(&ledger, "middle", "leaf", "turn-b");
    link(&ledger, "top", "unarmed", "turn-a");
    for child in ["middle", "leaf"] {
        arm(&ledger, child);
    }

    let mut halted = ledger.halt_idle_conversation(&id("top")).unwrap();
    halted.sort();
    assert_eq!(halted, [id("leaf"), id("middle")]);
    assert!(settled(&ledger, "top"));
    assert!(settled(&ledger, "middle"));
    assert_eq!(ledger.halt_idle_conversation(&id("top")).unwrap(), [""; 0]);
}
