use super::*;
use gent_ports::AgentChatReadLedger;

#[test]
fn a_prompt_written_into_a_turn_ends_with_it_when_codex_exits() {
    let mut running = running();
    let written = queue(&running, "written");
    running.host.tick().unwrap();
    assert_eq!(running.runner.state.lock().unwrap().steers.len(), 1);
    let waiting = queue(&running, "waiting");
    running
        .runner
        .state
        .lock()
        .unwrap()
        .effects
        .push_back(vec![CodexRunnerEffect::Exited { code: Some(1) }]);
    for _ in 0..4 {
        running.host.tick().unwrap();
    }
    let left_the_queue = facts(&running)
        .into_iter()
        .filter_map(|fact| match fact {
            ConversationActivityFact::PromptSteered {
                scope, message_id, ..
            } => Some((message_id, scope.turn_id)),
            ConversationActivityFact::PromptReleased { scope, message_id } => {
                Some((message_id, scope.turn_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        left_the_queue,
        [
            (written.message.message_id, running.turn.clone()),
            (waiting.message.message_id, waiting.message.turn_id)
        ]
    );
    let turn = running.ledger.find_turn(&running.turn).unwrap().unwrap();
    assert_eq!(turn.phase, DurableTurnPhase::Failed);
    let notices = running
        .ledger
        .read_agent_chat_transcript(&running.conversation.0, None, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.turn_id == running.turn && event.text.contains("Codex exited"))
        .count();
    assert_eq!(notices, 1);
}
