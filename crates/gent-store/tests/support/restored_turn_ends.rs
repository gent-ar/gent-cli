use gent_ports::AgentChatReadLedger;
use gent_types::AgentChatTurnEnd;

use super::*;

#[test]
fn a_restore_past_the_interrupted_turn_reports_the_turn_before_it() {
    let mut chat = chat(&["one"]);
    chat.turn_ending("two", TurnPhase::Interrupted);
    let ended = |chat: &Chat| {
        let summary = chat.ledger.read_agent_chat_summary(&chat.id.0).unwrap();
        summary.last_turn_ended
    };
    let summaries = |chat: &Chat| {
        let events = chat.page(0);
        events
            .iter()
            .filter(|event| event.kind == "summary")
            .count()
    };
    assert_eq!(ended(&chat), Some(AgentChatTurnEnd::Interrupted));
    let before = summaries(&chat);
    chat.restore("turnEnd-one");
    assert_eq!(ended(&chat), None);
    assert!(summaries(&chat) > before);
    chat.restore("turnEnd-two");
    assert_eq!(ended(&chat), Some(AgentChatTurnEnd::Interrupted));
}
