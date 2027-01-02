use gent_ports::ProviderUsageLedger;
use gent_types::{
    AgentChatProvider::{Claude, Codex},
    ProviderRateLimit,
};
use serde_json::{Value, json};

use super::ProviderAccountHost;
use crate::{
    provider_accounts::test_support::{FakeProviders, accounts, add},
    provider_auth_api::StandaloneProviderAuthPort,
};

fn claude(percent: u32) -> Value {
    json!({"type":"control_response","response":{"subtype":"success","request_id":"gent-usage",
        "response":{"rate_limits_available":true,"rate_limits":{
            "seven_day":{"utilization":percent,"resets_at":"2099-01-05T05:00:00+00:00"}}}}})
}

fn codex(percent: u32) -> Value {
    json!({"id":2,"result":{"rateLimits":{"limitId":"codex",
        "primary":{"usedPercent":percent,"windowDurationMins":300,"resetsAt":4_000_000_000_u64}}}})
}

#[test]
fn a_read_fetches_every_account_and_a_failed_fetch_keeps_what_was_stored() {
    let data = tempfile::tempdir().unwrap();
    let providers = FakeProviders::install(data.path());
    let accounts = accounts(data.path());
    let (work, client, broken) = (
        add(&accounts, Claude, "work"),
        add(&accounts, Codex, "client"),
        add(&accounts, Claude, "broken"),
    );
    let stale = ProviderRateLimit {
        window: "five_hour".into(),
        window_minutes: Some(300),
        used_percent: Some(3),
        resets_at: Some(4_000_000_000),
        exhausted: false,
    };
    for account in ["default", &work, &broken] {
        accounts
            .ledger
            .replace_provider_usage(Claude, account, std::slice::from_ref(&stale))
            .unwrap();
    }
    let answer = |path: std::path::PathBuf, frame: Value| {
        std::fs::write(path, format!("{frame}\n")).unwrap();
    };
    let home = |provider, account: &str| {
        let home = accounts.home(provider, Some(account)).unwrap();
        home.directory().unwrap().join("usage.json")
    };
    answer(data.path().join("claude-usage.json"), claude(34));
    answer(data.path().join("codex-usage.json"), codex(12));
    answer(home(Claude, &work), claude(100));
    answer(home(Codex, &client), codex(7));
    answer(
        home(Claude, &broken),
        json!({"type":"control_response","response":{"subtype":"error","request_id":"gent-usage",
            "error":"unknown request"}}),
    );
    let auth = StandaloneProviderAuthPort::for_test(providers.executables());
    ProviderAccountHost::new(accounts.clone(), auth, || {}).refresh_usage();
    let mut read = accounts
        .ledger
        .provider_usage()
        .unwrap()
        .into_iter()
        .map(|usage| {
            let [limit] = usage.limits.as_slice() else {
                panic!("stale windows must be gone: {usage:?}");
            };
            (
                usage.account_id.clone(),
                limit.window.clone(),
                limit.used_percent,
            )
        })
        .collect::<Vec<_>>();
    read.sort();
    let mut expected = vec![
        (None, "primary".to_owned(), Some(12)),
        (None, "seven_day".to_owned(), Some(34)),
        (Some(work), "seven_day".to_owned(), Some(100)),
        (Some(client), "primary".to_owned(), Some(7)),
        (Some(broken), stale.window, stale.used_percent),
    ];
    expected.sort();
    assert_eq!(read, expected);
}
