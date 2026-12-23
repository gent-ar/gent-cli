use super::*;
use gent_ports::ConversationLedger;
use gent_ports::Ledger;

#[test]
fn a_restarted_gentd_accepts_send_now_and_never_joins_the_old_turn() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    let first = prompt(&ledger, &conversation, "first", Disposition::Queue);
    let second = prompt(&ledger, &conversation, "second", Disposition::Queue);
    request(&ledger, &conversation, &first, "old-host-accepted").unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    let (_, run, turn) = ledger
        .steer_queued_agent_chat_prompt(
            &ReceiptId("pressed-after-restart".into()),
            HostEpoch(2),
            &conversation,
            &second.message.message_id,
        )
        .unwrap();
    assert_eq!((run, turn), (second.run_id.clone(), None));
    assert!(
        ledger
            .claim_steered_agent_chat_prompt_for_turn(
                "new-owner",
                HostEpoch(2),
                &original.run_id,
                &original.message.turn_id
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn send_now_after_a_published_terminal_is_accepted_before_the_dispatch_catches_up() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    let first = prompt(&ledger, &conversation, "first", Disposition::Queue);
    let second = prompt(&ledger, &conversation, "second", Disposition::Queue);
    request(&ledger, &conversation, &first, "accepted-before-terminal").unwrap();
    ledger
        .append_conversation_activity(&ConversationActivityFact::Terminal {
            scope: gent_types::ConversationActivityScope {
                conversation_id: conversation.0.clone(),
                run_id: original.run_id.0.clone(),
                turn_id: original.message.turn_id.clone(),
                host_epoch: HostEpoch(1),
                cursor: 999,
            },
            phase: gent_types::TurnPhase::Ready,
            cause: None,
        })
        .unwrap();
    assert_eq!(
        ledger
            .find_turn(&original.message.turn_id)
            .unwrap()
            .unwrap()
            .phase,
        DurableTurnPhase::Completed
    );
    assert!(request(&ledger, &conversation, &second, "pressed-after-terminal").is_ok());
    assert!(claim(&ledger, &original).is_none());
}

#[test]
fn a_send_now_prompt_whose_turn_ended_runs_ahead_of_an_older_queued_prompt() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    prompt(&ledger, &conversation, "older", Disposition::Queue);
    let queued = prompt(&ledger, &conversation, "queued", Disposition::Queue);
    request(&ledger, &conversation, &queued, "original-click").unwrap();
    finish(&ledger, &original);
    let claimed = ledger
        .claim_agent_chat_prompt_dispatch(
            DAEMON,
            HostEpoch(1),
            gent_types::AgentChatProvider::Codex,
        )
        .unwrap()
        .unwrap();
    assert_eq!(claimed.message, queued.message);
}
