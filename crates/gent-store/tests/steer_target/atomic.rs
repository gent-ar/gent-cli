use super::*;
use gent_ports::{AgentChatPromptLedger, AgentChatReadLedger, ConversationLedger};
use gent_types::{AgentChatPromptCreate, AgentChatRequestId};

fn input(conversation: &AgentChatConversationId) -> AgentChatPromptCreate {
    AgentChatPromptCreate {
        request_id: AgentChatRequestId("primary-steer".into()),
        receipt_id: ReceiptId("receipt-primary-steer".into()),
        host_epoch: HostEpoch(1),
        conversation_id: conversation.clone(),
        disposition: Disposition::Queue,
        text: "primary explicit steer".into(),
        attachment_ids: vec![],
        tool_source_ids: vec![],
    }
}

#[test]
fn a_primary_steer_whose_target_ends_before_claim_runs_as_the_next_turn() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    let create = input(&conversation);
    let (queued, _, _) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    finish(&ledger, &original);
    ledger
        .release_agent_chat_prompt_after_readiness(
            &queued.message.message_id,
            &queued.run_id,
            HostEpoch(1),
        )
        .unwrap();
    assert!(request(&ledger, &conversation, &queued, "arrived-after-terminal").is_ok());
    let dispatched = ledger
        .claim_agent_chat_prompt_dispatch(
            DAEMON,
            HostEpoch(1),
            gent_types::AgentChatProvider::Codex,
        )
        .unwrap();
    assert_eq!(dispatched.unwrap().message, queued.message);
    assert_eq!(
        ledger
            .find_turn(&queued.message.turn_id)
            .unwrap()
            .unwrap()
            .phase,
        DurableTurnPhase::Active
    );
    let (replay, _, turn) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    assert_eq!(turn, None);
    assert_eq!(replay.message, queued.message);
    assert_eq!(replay.receipt, queued.receipt);
    assert!(claim(&ledger, &original).is_none());
}

#[test]
fn atomic_primary_interrupts_its_target_and_runs_as_the_next_turn() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    let create = input(&conversation);
    let (queued, _, _) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    ledger
        .release_agent_chat_prompt_after_readiness(
            &queued.message.message_id,
            &queued.run_id,
            HostEpoch(1),
        )
        .unwrap();
    assert!(
        ledger
            .claim_agent_chat_prompt_dispatch_excluding_runs(
                DAEMON,
                HostEpoch(1),
                gent_types::AgentChatProvider::Codex,
                std::slice::from_ref(&original.run_id),
            )
            .unwrap()
            .is_none()
    );
    let facts = ledger
        .read_conversation_activity_page(&conversation.0, &original.run_id.0, 0, 50)
        .unwrap()
        .facts;
    assert!(facts.iter().any(|fact| matches!(fact,ConversationActivityFact::PromptSteerRequested {scope,message_id,receipt_id}
        if scope.turn_id==original.message.turn_id && message_id==&queued.message.message_id && receipt_id==&create.receipt_id.0)));
    assert!(claim(&ledger, &original).is_none());
    ledger
        .settle_agent_chat_prompt_terminal(
            &original.message.message_id,
            DAEMON,
            HostEpoch(1),
            DurableTurnPhase::Interrupted,
        )
        .unwrap();
    let next = ledger
        .claim_agent_chat_prompt_dispatch(
            DAEMON,
            HostEpoch(1),
            gent_types::AgentChatProvider::Codex,
        )
        .unwrap();
    assert_eq!(next.unwrap().message, queued.message);
}

#[test]
fn text_steered_after_its_target_ended_runs_as_the_next_turn() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    finish(&ledger, &original);
    let create = input(&conversation);
    let (saved, run, turn) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    assert_eq!((run, turn), (saved.run_id.clone(), None));
    ledger
        .release_agent_chat_prompt_after_readiness(
            &saved.message.message_id,
            &saved.run_id,
            HostEpoch(1),
        )
        .unwrap();
    let next = ledger
        .claim_agent_chat_prompt_dispatch(
            DAEMON,
            HostEpoch(1),
            gent_types::AgentChatProvider::Codex,
        )
        .unwrap();
    assert_eq!(next.unwrap().message, saved.message);
}

#[test]
fn a_lost_reply_retry_returns_the_saved_text_even_after_gentd_restarted() {
    let (ledger, conversation) = ledger();
    active(&ledger, &conversation);
    let create = input(&conversation);
    let (saved, _, _) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    let retry = AgentChatPromptCreate {
        host_epoch: HostEpoch(2),
        ..create
    };
    let (replay, _, turn) = ledger.save_agent_chat_prompt_for_steer(&retry).unwrap();
    assert_eq!(replay.message, saved.message);
    assert_eq!(turn, None);
    assert_eq!(steer_requests(&ledger, &conversation), 1);
}

#[test]
fn atomic_validation_failure_rolls_back_message_receipt_and_target_together() {
    let (ledger, conversation) = ledger();
    let original = active(&ledger, &conversation);
    let mut create = input(&conversation);
    create.attachment_ids = vec!["missing-attachment".into()];
    assert!(ledger.save_agent_chat_prompt_for_steer(&create).is_err());
    assert!(
        ledger
            .read_agent_chat_transcript(&conversation.0, None, 100)
            .unwrap()
            .events
            .iter()
            .all(|event| event.text != create.text)
    );
    create.attachment_ids.clear();
    let (saved, _, turn) = ledger.save_agent_chat_prompt_for_steer(&create).unwrap();
    assert_eq!(turn, Some(original.message.turn_id));
    assert_eq!(saved.receipt.receipt_id, create.receipt_id);
}
