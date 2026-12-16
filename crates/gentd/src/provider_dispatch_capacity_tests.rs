use gent_ports::ConversationLedger;
use gent_store::SqliteLedger;
use gent_types::DurableTurnPhase;

use super::claude_warm_pool_tests::Pool as ClaudePool;
use super::codex_warm_pool_tests::Pool as CodexPool;

const PARKED: [&str; 4] = ["a", "b", "c", "d"];

fn phase(ledger: &SqliteLedger, run_id: &str) -> DurableTurnPhase {
    ledger.list_run_turns(run_id).unwrap()[0].phase
}

#[test]
fn a_claude_prompt_starts_and_settles_while_every_slot_holds_an_open_turn() {
    let mut pool = ClaudePool::new(PARKED.len());
    for key in PARKED {
        let conversation = pool.conversation(key);
        pool.send(&conversation, key);
    }
    let waiting = pool.conversation("e");

    let run_id = pool.send(&waiting, "e");
    pool.finish(run_id.clone());

    assert_eq!(phase(&pool.ledger, &run_id), DurableTurnPhase::Completed);
    for key in PARKED {
        assert_eq!(
            phase(&pool.ledger, &format!("run-{key}")),
            DurableTurnPhase::Active
        );
    }
}

#[test]
fn a_codex_prompt_starts_and_settles_while_every_slot_holds_an_open_turn() {
    let mut pool = CodexPool::new(PARKED.len());
    for key in PARKED {
        let conversation = pool.conversation(key);
        pool.send(&conversation, key);
    }
    let waiting = pool.conversation("e");

    let run_id = pool.send(&waiting, "e");
    pool.finish(&run_id);

    assert_eq!(phase(&pool.ledger, &run_id), DurableTurnPhase::Completed);
    for key in PARKED {
        assert_eq!(
            phase(&pool.ledger, &format!("run-{key}")),
            DurableTurnPhase::Active
        );
    }
}
