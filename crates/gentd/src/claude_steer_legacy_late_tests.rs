use super::*;

#[test]
fn a_take_up_after_the_result_in_the_same_batch_becomes_the_next_turn_without_a_resend() {
    let mut scenario = joined_scenario();
    let queued_id = scenario.queued.message.message_id.clone();
    scenario.runner.0.lock().unwrap().effects.push_back(vec![
        output("first"),
        phase(TurnPhase::Ready),
        ClaudeRunnerEffect::MessageStarted {
            message_id: queued_id,
        },
        output("second"),
        phase(TurnPhase::Ready),
    ]);
    scenario.host.tick().unwrap();

    let queued_turn = scenario.queued.message.turn_id.clone();
    assert_eq!(
        scenario
            .ledger
            .find_turn(&scenario.active.message.turn_id)
            .unwrap()
            .unwrap()
            .phase,
        DurableTurnPhase::Completed
    );
    assert_eq!(
        scenario
            .ledger
            .find_turn(&queued_turn)
            .unwrap()
            .unwrap()
            .phase,
        DurableTurnPhase::Completed
    );
    assert_eq!(
        kinds(&scenario),
        [
            ("promptQueued".into(), queued_turn.clone()),
            ("promptReleased".into(), queued_turn.clone())
        ]
    );
    assert_eq!(turn_of(&scenario, "second"), queued_turn);
    let state = scenario.runner.0.lock().unwrap();
    assert_eq!((state.steers.len(), state.starts), (1, 1));
}

#[test]
fn a_prompt_claude_never_reported_started_runs_once_after_claude_exits() {
    let mut scenario = joined_scenario();
    scenario
        .runner
        .0
        .lock()
        .unwrap()
        .effects
        .push_back(vec![ClaudeRunnerEffect::Exited { code: Some(1) }]);
    for _ in 0..4 {
        scenario.host.tick().unwrap();
    }
    let queued_turn = scenario.queued.message.turn_id.clone();
    assert_eq!(
        kinds(&scenario),
        [
            ("promptQueued".into(), queued_turn.clone()),
            ("promptReleased".into(), queued_turn)
        ]
    );
    let state = scenario.runner.0.lock().unwrap();
    assert_eq!((state.steers.len(), state.starts + state.resumes), (1, 2));
}

#[test]
fn a_prompt_written_into_a_run_gentd_had_to_stop_ends_with_its_turn() {
    let mut scenario = joined_scenario();
    scenario.runner.0.lock().unwrap().poll_failure = true;
    scenario.host.tick().unwrap();
    scenario.runner.0.lock().unwrap().poll_failure = false;
    for _ in 0..3 {
        scenario.host.tick().unwrap();
    }
    assert_eq!(
        kinds(&scenario),
        [
            (
                "promptQueued".into(),
                scenario.queued.message.turn_id.clone()
            ),
            (
                "promptSteered".into(),
                scenario.active.message.turn_id.clone()
            )
        ]
    );
    let state = scenario.runner.0.lock().unwrap();
    assert_eq!((state.steers.len(), state.starts + state.resumes), (1, 1));
}
