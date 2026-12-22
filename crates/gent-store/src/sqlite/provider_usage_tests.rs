use super::*;

fn limit(used_percent: Option<u32>, resets_at: u64, exhausted: bool) -> ProviderRateLimit {
    ProviderRateLimit {
        window: "five_hour".into(),
        window_minutes: Some(300),
        used_percent,
        resets_at: Some(resets_at),
        exhausted,
    }
}

const FUTURE: u64 = 4_000_000_000;

#[test]
fn the_latest_fact_per_provider_window_is_kept() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let record = |provider, limit: &ProviderRateLimit| {
        ledger
            .record_provider_rate_limit(provider, "run", limit)
            .unwrap();
    };
    record(AgentChatProvider::Claude, &limit(Some(40), FUTURE, false));
    record(AgentChatProvider::Claude, &limit(None, FUTURE, true));
    record(AgentChatProvider::Codex, &limit(Some(7), FUTURE, false));
    let usage = ledger.provider_usage().unwrap();
    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0].provider, AgentChatProvider::Claude);
    assert_eq!(usage[0].limits, [limit(Some(40), FUTURE, true)]);
    assert_eq!(usage[1].limits, [limit(Some(7), FUTURE, false)]);
    record(AgentChatProvider::Claude, &limit(None, FUTURE + 1, false));
    assert_eq!(
        ledger.provider_usage().unwrap()[0].limits,
        [limit(None, FUTURE + 1, false)]
    );
}

#[test]
fn a_window_that_already_reset_is_not_reported() {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .record_provider_rate_limit(AgentChatProvider::Codex, "run", &limit(Some(100), 10, true))
        .unwrap();
    assert_eq!(ledger.provider_usage().unwrap(), []);
}

#[test]
fn repeating_a_known_fact_wakes_nobody() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let fact = limit(Some(40), FUTURE, false);
    ledger
        .record_provider_rate_limit(AgentChatProvider::Claude, "run", &fact)
        .unwrap();
    let mut commits = ledger.commits();
    commits.borrow_and_update();
    ledger
        .record_provider_rate_limit(AgentChatProvider::Claude, "run", &fact)
        .unwrap();
    assert!(!commits.has_changed().unwrap());
}
