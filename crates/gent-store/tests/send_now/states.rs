use super::*;
use gent_ports::{LedgerError, NormalizedSessionBatchLedger};
use gent_types::AgentChatRejection;

type Decision = (AgentChatRunId, Option<String>);

fn queue(ledger: &SqliteLedger, request: &str) -> AgentChatPromptSaved {
    prompt(ledger, request, AgentChatPromptDisposition::Queue, &[])
}

fn press_at(
    ledger: &SqliteLedger,
    epoch: HostEpoch,
    receipt: &str,
    message_id: &str,
) -> Result<Decision, LedgerError> {
    ledger
        .steer_queued_agent_chat_prompt(
            &ReceiptId(receipt.into()),
            epoch,
            &conversation(),
            message_id,
        )
        .map(|(_, run, turn)| (run, turn))
}

fn press(ledger: &SqliteLedger, receipt: &str, saved: &AgentChatPromptSaved) -> Option<String> {
    press_at(ledger, EPOCH, receipt, &saved.message.message_id)
        .unwrap()
        .1
}

fn refused(ledger: &SqliteLedger, receipt: &str, message_id: &str) -> bool {
    matches!(
        press_at(ledger, EPOCH, receipt, message_id),
        Err(LedgerError::Rejected(
            AgentChatRejection::QueuedPromptNotSteerable
        ))
    )
}

fn next(ledger: &SqliteLedger, epoch: HostEpoch) -> Option<String> {
    ledger
        .claim_agent_chat_prompt_dispatch(DAEMON, epoch, AgentChatProvider::Claude)
        .unwrap()
        .map(|saved| saved.message.message_id)
}

fn launch(ledger: &SqliteLedger, message_id: &str) {
    ledger
        .begin_agent_chat_prompt_launch(message_id, DAEMON, EPOCH)
        .unwrap();
}

fn start_next(ledger: &SqliteLedger) -> String {
    let message_id = next(ledger, EPOCH).unwrap();
    launch(ledger, &message_id);
    ledger
        .confirm_agent_chat_prompt_started(&message_id, DAEMON, EPOCH)
        .unwrap();
    message_id
}

fn restart(ledger: &SqliteLedger) {
    ledger.close_ingress(EPOCH).unwrap();
    ledger.fence_and_open(EPOCH).unwrap();
}

fn requests(ledger: &SqliteLedger) -> usize {
    facts(ledger, "promptSteerRequested").len()
}

#[test]
fn a_turn_that_just_ended_leaves_the_pressed_prompt_first_in_the_queue() {
    let ledger = ledger();
    let turn = running(&ledger);
    let older = queue(&ledger, "older");
    let pressed = queue(&ledger, "pressed");
    end_turn(&ledger, &turn, DurableTurnPhase::Completed);

    assert_eq!(press(&ledger, "send-now", &pressed), None);
    assert_eq!(requests(&ledger), 1);
    assert_eq!(next(&ledger, EPOCH), Some(pressed.message.message_id));
    assert_eq!(next(&ledger, EPOCH), Some(older.message.message_id));
}

#[test]
fn the_next_turn_is_interrupted_when_it_already_replaced_the_one_on_screen() {
    let ledger = ledger();
    let turn = running(&ledger);
    let following = queue(&ledger, "following");
    let pressed = queue(&ledger, "pressed");
    end_turn(&ledger, &turn, DurableTurnPhase::Completed);
    assert_eq!(start_next(&ledger), following.message.message_id);

    assert_eq!(
        press(&ledger, "send-now", &pressed),
        Some(following.message.turn_id.clone())
    );
    end_turn(&ledger, &following, DurableTurnPhase::Interrupted);
    assert_eq!(
        facts(&ledger, "terminal").last().unwrap()["cause"],
        "steered"
    );
    assert_eq!(next(&ledger, EPOCH), Some(pressed.message.message_id));
}

#[test]
fn a_turn_no_user_prompt_started_is_interrupted() {
    let ledger = ledger();
    let turn = running(&ledger);
    end_turn(&ledger, &turn, DurableTurnPhase::Completed);
    let provider_turn = ledger
        .start_provider_turn("conversation-1", "run-1", EPOCH)
        .unwrap();
    let pressed = queue(&ledger, "pressed");

    assert_eq!(
        press(&ledger, "send-now", &pressed),
        Some(provider_turn.clone())
    );
    ledger
        .settle_provider_turn(&provider_turn, EPOCH, DurableTurnPhase::Interrupted)
        .unwrap();
    assert_eq!(next(&ledger, EPOCH), Some(pressed.message.message_id));
}

#[test]
fn a_turn_that_is_still_launching_is_interrupted() {
    let ledger = ledger();
    let launching = prompt(&ledger, "send", AgentChatPromptDisposition::Send, &[]);
    assert_eq!(
        next(&ledger, EPOCH),
        Some(launching.message.message_id.clone())
    );
    let pressed = queue(&ledger, "pressed");
    assert_eq!(
        press(&ledger, "send-now", &pressed),
        Some(launching.message.turn_id)
    );
}

#[test]
fn a_prompt_queued_under_an_earlier_gentd_is_sent_after_the_restart() {
    let ledger = ledger();
    running(&ledger);
    let older = queue(&ledger, "older");
    let pressed = queue(&ledger, "pressed");
    restart(&ledger);

    let (run, turn) = press_at(
        &ledger,
        HostEpoch(2),
        "send-now",
        &pressed.message.message_id,
    )
    .unwrap();
    assert_eq!((run, turn), (pressed.run_id.clone(), None));
    assert_eq!(
        next(&ledger, HostEpoch(2)),
        Some(pressed.message.message_id)
    );
    assert_eq!(next(&ledger, HostEpoch(2)), Some(older.message.message_id));
}

#[test]
fn the_same_receipt_is_answered_again_after_a_restart() {
    let ledger = ledger();
    let turn = running(&ledger);
    let pressed = queue(&ledger, "pressed");
    assert_eq!(
        press(&ledger, "send-now", &pressed),
        Some(turn.message.turn_id)
    );
    restart(&ledger);
    let (_, repeated) = press_at(
        &ledger,
        HostEpoch(2),
        "send-now",
        &pressed.message.message_id,
    )
    .unwrap();
    assert_eq!(repeated, None);
    assert_eq!(requests(&ledger), 1);
}

#[test]
fn pressing_twice_interrupts_once() {
    let ledger = ledger();
    let turn = running(&ledger);
    let pressed = queue(&ledger, "pressed");
    assert_eq!(
        press(&ledger, "first-press", &pressed),
        Some(turn.message.turn_id)
    );
    assert_eq!(press(&ledger, "second-press", &pressed), None);
    assert_eq!(requests(&ledger), 1);
}

#[test]
fn pressing_two_prompts_interrupts_once_and_requests_both() {
    let ledger = ledger();
    let turn = running(&ledger);
    let first = queue(&ledger, "first");
    let second = queue(&ledger, "second");
    assert_eq!(
        press(&ledger, "press-first", &first),
        Some(turn.message.turn_id)
    );
    assert_eq!(press(&ledger, "press-second", &second), None);
    assert_eq!(requests(&ledger), 2);
}

#[test]
fn a_prompt_that_is_already_on_its_way_is_never_interrupted_by_its_own_press() {
    let ledger = ledger();
    let pressed = queue(&ledger, "pressed");
    let message_id = pressed.message.message_id.clone();
    let steps: [(&str, &dyn Fn()); 4] = [
        ("claimed", &|| {
            assert_eq!(next(&ledger, EPOCH), Some(message_id.clone()));
        }),
        ("launching", &|| launch(&ledger, &message_id)),
        ("started", &|| {
            ledger
                .confirm_agent_chat_prompt_started(&message_id, DAEMON, EPOCH)
                .unwrap();
        }),
        ("finished", &|| {
            end_turn(&ledger, &pressed, DurableTurnPhase::Completed);
        }),
    ];
    for (state, reach) in steps {
        reach();
        assert_eq!(press(&ledger, state, &pressed), None, "{state}");
    }
    assert_eq!(requests(&ledger), 0);
    assert!(
        facts(&ledger, "terminal")
            .last()
            .unwrap()
            .get("cause")
            .is_none()
    );
}

#[test]
fn a_prompt_the_running_turn_already_took_in_is_not_sent_again() {
    let ledger = ledger();
    let turn = running(&ledger);
    let pressed = queue(&ledger, "pressed");
    let message_id = pressed.message.message_id.clone();
    assert_eq!(join(&ledger, &turn), Some(message_id.clone()));
    launch(&ledger, &message_id);
    ledger
        .deliver_steered_agent_chat_prompt(&message_id, DAEMON, EPOCH, &turn.message.turn_id)
        .unwrap();

    assert_eq!(press(&ledger, "send-now", &pressed), None);
    assert_eq!(requests(&ledger), 0);
    end_turn(&ledger, &turn, DurableTurnPhase::Completed);
    assert_eq!(next(&ledger, EPOCH), None);
}

#[test]
fn a_prompt_written_into_the_turn_comes_back_without_a_rejection_and_runs_next() {
    let ledger = ledger();
    let turn = running(&ledger);
    let pressed = queue(&ledger, "pressed");
    let message_id = pressed.message.message_id.clone();
    assert_eq!(join(&ledger, &turn), Some(message_id.clone()));
    launch(&ledger, &message_id);
    assert_eq!(
        press(&ledger, "send-now", &pressed),
        Some(turn.message.turn_id.clone())
    );
    ledger
        .return_steered_agent_chat_prompt(
            &message_id,
            DAEMON,
            EPOCH,
            &gent_types::AgentChatSteerReturn {
                turn_id: turn.message.turn_id.clone(),
                reason: gent_types::AgentChatSteerReturnReason::ProviderUnconfirmed,
                provider_message: None,
            },
        )
        .unwrap();
    end_turn(&ledger, &turn, DurableTurnPhase::Interrupted);
    assert!(facts(&ledger, "promptSteerRejected").is_empty());
    assert_eq!(next(&ledger, EPOCH), Some(message_id));
    assert_eq!(next(&ledger, EPOCH), None);
}

#[test]
fn pressing_a_prompt_after_a_restart_sends_it_only_if_it_was_never_written() {
    for written in [false, true] {
        let ledger = ledger();
        let turn = running(&ledger);
        let pressed = queue(&ledger, "pressed");
        let message_id = pressed.message.message_id.clone();
        assert_eq!(join(&ledger, &turn), Some(message_id.clone()));
        if written {
            launch(&ledger, &message_id);
        }
        restart(&ledger);

        let (_, interrupted) = press_at(&ledger, HostEpoch(2), "send-now", &message_id).unwrap();
        assert_eq!(interrupted, None);
        assert_eq!(
            next(&ledger, HostEpoch(2)),
            (!written).then_some(message_id)
        );
        assert_eq!(next(&ledger, HostEpoch(2)), None);
    }
}

#[test]
fn canceled_withdrawn_and_unknown_prompts_are_refused() {
    let ledger = ledger();
    running(&ledger);
    let canceled = queue(&ledger, "canceled");
    let stopped = queue(&ledger, "stopped");
    cancel(&ledger, &canceled.message.message_id).unwrap();
    stop(&ledger, "stop-1");
    assert!(refused(
        &ledger,
        "press-canceled",
        &canceled.message.message_id
    ));
    assert!(refused(
        &ledger,
        "press-stopped",
        &stopped.message.message_id
    ));
    assert!(refused(&ledger, "press-unknown", "unknown-message"));
    assert_eq!(requests(&ledger), 0);
}
