use gent_ports::{
    AgentChatPromptLedger, AgentChatReadLedger, AgentChatSelectionLedger, AgentChatWorkspaceLedger,
    ConversationLedger, ConversationPromptLedger, Ledger, NormalizedSessionBatchLedger,
    ProviderUsageLedger,
};
use gent_types::*;

use super::*;

const EPOCH: HostEpoch = HostEpoch(1);

fn selection(provider: AgentChatProvider) -> AgentChatSelection {
    AgentChatSelection {
        provider,
        model: "haiku".into(),
        effort: AgentChatEffort::Low,
        mode: AgentChatMode::Ask,
    }
}

fn add(ledger: &SqliteLedger, provider: AgentChatProvider, label: &str) -> String {
    let receipt = ReceiptId(format!("add-{provider:?}-{label}"));
    ledger
        .add_provider_account(&receipt, EPOCH, provider, label)
        .unwrap()
        .1
        .account_id
}

fn remove(ledger: &SqliteLedger, account: &str) -> Result<Receipt, LedgerError> {
    ledger
        .begin_provider_account_removal(&ReceiptId(format!("remove-{account}")), EPOCH, account)
        .map(|(receipt, _)| receipt)
}

fn create(
    ledger: &SqliteLedger,
    key: &str,
    provider: AgentChatProvider,
    account: Option<&str>,
) -> Result<(), LedgerError> {
    ledger
        .create_agent_chat_conversation_placed(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId(format!("create-{key}")),
                idempotency_key: format!("create-{key}"),
                host_epoch: EPOCH,
                conversation_id: AgentChatConversationId(key.into()),
                run_id: AgentChatRunId(format!("{key}-run-0")),
                selection: selection(provider),
            },
            &WorkspaceRecord {
                workspace_id: "workspace".into(),
                canonical_path: "/work".into(),
            },
            None,
            account,
            false,
        )
        .map(|_| ())
}

fn switch(
    ledger: &SqliteLedger,
    key: &str,
    step: u32,
    provider: AgentChatProvider,
    account: Option<&str>,
) -> Result<(), LedgerError> {
    let parent = ledger.read_agent_chat_detail(key)?.current_run_id;
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            receipt_id: ReceiptId(format!("switch-{key}-{step}")),
            idempotency_key: format!("switch-{key}-{step}"),
            host_epoch: EPOCH,
            conversation_id: AgentChatConversationId(key.into()),
            parent_run_id: AgentChatRunId(parent),
            run_id: AgentChatRunId(format!("{key}-run-{step}")),
            selection: AgentChatSelection {
                model: format!("model-{step}"),
                ..selection(provider)
            },
            context_policy: ContextPolicy::Preserve,
            account_id: account.map(str::to_owned),
        })
        .map(|_| ())
}

fn account(ledger: &SqliteLedger, key: &str) -> Option<String> {
    ledger.read_agent_chat_summary(key).unwrap().account_id
}

fn runs(ledger: &SqliteLedger, key: &str) -> usize {
    ledger.read_agent_chat_detail(key).unwrap().runs.len()
}

fn prompt(ledger: &SqliteLedger, key: &str) {
    ledger.save_agent_chat_prompt(&prompt_for(key)).unwrap();
}

fn prompt_for(key: &str) -> AgentChatPromptCreate {
    AgentChatPromptCreate {
        request_id: AgentChatRequestId(format!("prompt-{key}")),
        receipt_id: ReceiptId(format!("prompt-{key}")),
        host_epoch: EPOCH,
        conversation_id: AgentChatConversationId(key.into()),
        text: "hello".into(),
        attachment_ids: Vec::new(),
        tool_source_ids: Vec::new(),
        disposition: AgentChatPromptDisposition::Send,
    }
}

fn code<T>(result: Result<T, LedgerError>) -> &'static str {
    match result {
        Err(LedgerError::Rejected(rejection)) => rejection.code(),
        Err(error) => panic!("unexpected {error}"),
        Ok(_) => "accepted",
    }
}

#[test]
fn a_replayed_add_returns_the_same_account_and_another_label_is_refused() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let receipt = ReceiptId("add".into());
    let claude = AgentChatProvider::Claude;
    let first = ledger
        .add_provider_account(&receipt, EPOCH, claude, " Work ")
        .unwrap();
    assert_eq!(first.1.label, "Work");
    assert!(
        first
            .1
            .account_id
            .chars()
            .all(|value| value.is_ascii_alphanumeric() || value == '-')
    );
    assert_eq!(
        ledger
            .add_provider_account(&receipt, EPOCH, claude, "Work")
            .unwrap(),
        first
    );
    assert!(
        ledger
            .add_provider_account(&receipt, EPOCH, claude, "Other")
            .is_err()
    );
    assert_eq!(ledger.provider_accounts().unwrap(), [first.1]);
}

#[test]
fn labels_and_the_number_of_accounts_are_bounded() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    for label in ["", "  ", "a\nb", &"x".repeat(65)] {
        assert_eq!(
            code(ledger.add_provider_account(&ReceiptId("bad".into()), EPOCH, claude, label)),
            "providerAccountLabelInvalid"
        );
    }
    let first = add(&ledger, claude, &"\u{e9}".repeat(64));
    for index in 1..8 {
        add(&ledger, claude, &format!("account {index}"));
    }
    let ninth = ReceiptId("ninth".into());
    assert_eq!(
        code(ledger.add_provider_account(&ninth, EPOCH, claude, "ninth")),
        "providerAccountLimitReached"
    );
    add(&ledger, AgentChatProvider::Codex, "other provider");
    remove(&ledger, &first).unwrap();
    ledger
        .add_provider_account(&ninth, EPOCH, claude, "ninth")
        .unwrap();
    assert_eq!(
        code(ledger.add_provider_account(
            &ReceiptId("local".into()),
            EPOCH,
            AgentChatProvider::Claurst,
            "local"
        )),
        "providerAccountUnsupported"
    );
}

#[test]
fn a_rename_keeps_the_account_and_needs_a_live_one() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let id = add(&ledger, AgentChatProvider::Codex, "old");
    let rename = |receipt: &str, id: &str| {
        ledger.rename_provider_account(&ReceiptId(receipt.into()), EPOCH, None, id, "new")
    };
    assert_eq!(rename("rename", &id).unwrap().1.label, "new");
    assert_eq!(
        code(rename("missing", "../../x")),
        "providerAccountNotFound"
    );
    remove(&ledger, &id).unwrap();
    assert_eq!(code(rename("late", &id)), "providerAccountRemoved");
}

#[test]
fn the_original_login_keeps_its_label_and_is_never_an_added_account() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    let rename = |ledger: &SqliteLedger, receipt: &str, provider, label: &str| {
        ledger.rename_provider_account(
            &ReceiptId(receipt.into()),
            EPOCH,
            provider,
            DEFAULT_PROVIDER_ACCOUNT_ID,
            label,
        )
    };
    let codex = Some(AgentChatProvider::Codex);
    let saved = rename(&ledger, "first", codex, " Personal ").unwrap();
    assert_eq!(
        saved.1,
        ProviderAccount {
            account_id: "default".into(),
            provider: AgentChatProvider::Codex,
            label: "Personal".into(),
            created_at_unix_ms: 0,
        }
    );
    rename(&ledger, "second", codex, "Mine").unwrap();
    for (provider, label, refusal) in [
        (None, "Mine", "providerAccountNotFound"),
        (codex, " ", "providerAccountLabelInvalid"),
        (
            Some(AgentChatProvider::Claurst),
            "Mine",
            "providerAccountUnsupported",
        ),
    ] {
        assert_eq!(code(rename(&ledger, "refused", provider, label)), refusal);
    }
    for index in 0..MAX_ADDED_PROVIDER_ACCOUNTS {
        add(&ledger, AgentChatProvider::Codex, &index.to_string());
    }
    drop(ledger);
    let ledger = SqliteLedger::open(&path).unwrap();
    assert_eq!(
        rename(&ledger, "first", codex, " Personal ").unwrap(),
        saved
    );
    assert!(rename(&ledger, "first", codex, "Other").is_err());
    assert_eq!(
        ledger.standard_provider_labels().unwrap(),
        [(AgentChatProvider::Codex, "Mine".to_owned())].into()
    );
    let accounts = ledger.provider_accounts().unwrap();
    assert_eq!(accounts.len(), MAX_ADDED_PROVIDER_ACCOUNTS);
    assert!(
        accounts
            .iter()
            .all(|account| account.account_id != "default")
    );
}

#[test]
fn a_fetched_snapshot_replaces_the_usage_of_its_account_only() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    let limit = |window: &str, used| ProviderRateLimit {
        window: window.into(),
        window_minutes: None,
        used_percent: Some(used),
        resets_at: None,
        exhausted: false,
    };
    let replace = |account: &str, limits: &[ProviderRateLimit]| {
        ledger.replace_provider_usage(claude, account, limits)
    };
    replace("default", &[limit("five_hour", 5), limit("seven_day", 0)]).unwrap();
    replace(&id, &[limit("seven_day", 90)]).unwrap();
    let stale = ledger.provider_usage().unwrap();
    ledger
        .lock()
        .unwrap()
        .execute(
            "UPDATE provider_account_rate_limits SET updated_at_unix_ms = 1",
            [],
        )
        .unwrap();
    replace("default", &[limit("seven_day", 34)]).unwrap();
    let usage = ledger.provider_usage().unwrap();
    assert_eq!(usage[0].limits, [limit("seven_day", 34)]);
    assert!(usage[0].updated_at_unix_ms >= stale[0].updated_at_unix_ms);
    assert_eq!(
        (usage[1].account_id.as_ref(), &usage[1].limits),
        (Some(&id), &stale[1].limits)
    );
    assert_eq!(usage[1].updated_at_unix_ms, 1);
    replace("default", &[]).unwrap();
    assert_eq!(ledger.provider_usage().unwrap().len(), 1);
    remove(&ledger, &id).unwrap();
    assert_eq!(
        code(replace(&id, &[limit("seven_day", 90)])),
        "providerAccountRemoved"
    );
    assert_eq!(ledger.provider_usage().unwrap(), []);
}

#[test]
fn the_account_of_a_run_survives_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    let id = add(&ledger, AgentChatProvider::Claude, "work");
    create(&ledger, "chat", AgentChatProvider::Claude, Some(&id)).unwrap();
    drop(ledger);
    let ledger = SqliteLedger::open(&path).unwrap();
    assert_eq!(account(&ledger, "chat"), Some(id.clone()));
    assert_eq!(
        ledger.run_provider_account("chat-run-0").unwrap(),
        Some(id.clone())
    );
    assert_eq!(
        ledger.read_agent_chat_detail("chat").unwrap().runs[0].account_id,
        Some(id)
    );
}

#[test]
fn another_account_makes_a_child_run_and_the_same_account_does_not() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    create(&ledger, "chat", claude, None).unwrap();
    switch(&ledger, "chat", 1, claude, None).unwrap();
    switch(&ledger, "chat", 2, claude, Some("default")).unwrap();
    assert_eq!((runs(&ledger, "chat"), account(&ledger, "chat")), (1, None));
    switch(&ledger, "chat", 3, claude, Some(&id)).unwrap();
    assert_eq!(runs(&ledger, "chat"), 2);
    switch(&ledger, "chat", 4, claude, None).unwrap();
    switch(&ledger, "chat", 5, claude, Some(&id)).unwrap();
    assert_eq!(runs(&ledger, "chat"), 2);
    assert_eq!(account(&ledger, "chat"), Some(id));
    switch(&ledger, "chat", 6, claude, Some("default")).unwrap();
    assert_eq!((runs(&ledger, "chat"), account(&ledger, "chat")), (3, None));
}

#[test]
fn returning_to_a_provider_keeps_its_last_account() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    create(&ledger, "chat", claude, Some(&id)).unwrap();
    switch(&ledger, "chat", 1, AgentChatProvider::Codex, None).unwrap();
    assert_eq!(account(&ledger, "chat"), None);
    switch(&ledger, "chat", 2, claude, None).unwrap();
    assert_eq!(account(&ledger, "chat"), Some(id));
}

fn make_default(
    ledger: &SqliteLedger,
    receipt: &str,
    provider: AgentChatProvider,
    account: &str,
) -> Result<Receipt, LedgerError> {
    ledger.set_default_provider_account(&ReceiptId(receipt.into()), EPOCH, provider, account)
}

#[test]
fn the_default_account_starts_new_chats_and_a_first_run_on_its_provider_only() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let (claude, codex) = (AgentChatProvider::Claude, AgentChatProvider::Codex);
    let work = add(&ledger, claude, "work");
    let other = add(&ledger, claude, "other");
    let team = add(&ledger, codex, "team");
    create(&ledger, "before", claude, None).unwrap();
    create(&ledger, "chosen", claude, Some(&other)).unwrap();
    make_default(&ledger, "claude", claude, &work).unwrap();
    make_default(&ledger, "codex", codex, &team).unwrap();
    create(&ledger, "new", claude, None).unwrap();
    create(&ledger, "original", claude, Some("default")).unwrap();
    assert_eq!(account(&ledger, "new"), Some(work.clone()));
    assert_eq!(account(&ledger, "original"), None);
    for (key, kept) in [
        ("before", None),
        ("original", None),
        ("chosen", Some(other)),
    ] {
        switch(&ledger, key, 1, codex, None).unwrap();
        assert_eq!(account(&ledger, key), Some(team.clone()));
        switch(&ledger, key, 2, claude, None).unwrap();
        assert_eq!(account(&ledger, key), kept, "{key}");
    }
    remove(&ledger, &work).unwrap();
    assert_eq!(
        ledger.default_provider_accounts().unwrap(),
        [(codex, team)].into()
    );
    create(&ledger, "later", claude, None).unwrap();
    assert_eq!(account(&ledger, "later"), None);
    assert_eq!(account(&ledger, "new"), Some(work));
}

#[test]
fn only_a_live_account_of_the_provider_becomes_its_default() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let (claude, codex) = (AgentChatProvider::Claude, AgentChatProvider::Codex);
    let work = add(&ledger, claude, "work");
    let gone = add(&ledger, claude, "gone");
    remove(&ledger, &gone).unwrap();
    let first = make_default(&ledger, "first", claude, &work).unwrap();
    for (receipt, provider, id, expected) in [
        ("nobody", claude, "nobody", "providerAccountNotFound"),
        ("foreign", codex, work.as_str(), "providerAccountNotFound"),
        ("gone", claude, gone.as_str(), "providerAccountRemoved"),
        (
            "local",
            AgentChatProvider::Claurst,
            "default",
            "providerAccountUnsupported",
        ),
    ] {
        assert_eq!(code(make_default(&ledger, receipt, provider, id)), expected);
    }
    let default = || ledger.default_provider_account(claude).unwrap();
    assert_eq!(default(), Some(work.clone()));
    make_default(&ledger, "back", claude, "default").unwrap();
    assert_eq!(default(), None);
    assert_eq!(
        make_default(&ledger, "first", claude, &work).unwrap(),
        first
    );
    assert_eq!(default(), None);
}

#[test]
fn an_unknown_or_foreign_or_removed_account_is_refused() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let codex = add(&ledger, AgentChatProvider::Codex, "codex");
    let gone = add(&ledger, claude, "gone");
    remove(&ledger, &gone).unwrap();
    for (id, expected) in [
        ("nobody", "providerAccountNotFound"),
        ("..\\..\\x", "providerAccountNotFound"),
        (codex.as_str(), "providerAccountNotFound"),
        (gone.as_str(), "providerAccountRemoved"),
    ] {
        assert_eq!(code(create(&ledger, "new", claude, Some(id))), expected);
    }
    create(&ledger, "chat", claude, None).unwrap();
    assert_eq!(
        code(switch(&ledger, "chat", 1, claude, Some(&gone))),
        "providerAccountRemoved"
    );
    assert_eq!(runs(&ledger, "chat"), 1);
}

#[test]
fn an_account_with_an_open_turn_is_not_removed() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let id = add(&ledger, AgentChatProvider::Claude, "work");
    create(&ledger, "chat", AgentChatProvider::Claude, Some(&id)).unwrap();
    prompt(&ledger, "chat");
    assert_eq!(code(remove(&ledger, &id)), "providerAccountInUse");
    assert_eq!(ledger.provider_accounts().unwrap().len(), 1);
}

#[test]
fn a_removed_account_stays_bound_and_is_never_replaced_by_the_default() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    create(&ledger, "chat", claude, Some(&id)).unwrap();
    let receipt = remove(&ledger, &id).unwrap();
    assert_eq!(remove(&ledger, &id).unwrap(), receipt);
    assert_eq!(account(&ledger, "chat"), Some(id.clone()));
    assert_eq!(
        code(ledger.require_provider_account(&id)),
        "providerAccountRemoved"
    );
    switch(&ledger, "chat", 1, claude, None).unwrap();
    assert_eq!(account(&ledger, "chat"), Some(id.clone()));
    assert_eq!(ledger.removed_provider_accounts().unwrap(), [(claude, id)]);
}

#[test]
fn usage_is_kept_apart_per_account() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    create(&ledger, "mine", claude, None).unwrap();
    create(&ledger, "work", claude, Some(&id)).unwrap();
    for (run, used) in [("mine-run-0", 10), ("work-run-0", 90)] {
        ledger
            .record_provider_rate_limit(
                claude,
                run,
                &ProviderRateLimit {
                    window: "five_hour".into(),
                    window_minutes: Some(300),
                    used_percent: Some(used),
                    resets_at: Some(4_000_000_000),
                    exhausted: false,
                },
            )
            .unwrap();
    }
    let used = |usage: &[ProviderUsage]| {
        usage
            .iter()
            .map(|entry| (entry.account_id.clone(), entry.limits[0].used_percent))
            .collect::<Vec<_>>()
    };
    let usage = ledger.provider_usage().unwrap();
    assert_eq!(
        used(&usage),
        [(None, Some(10)), (Some(id.clone()), Some(90))]
    );
    remove(&ledger, &id).unwrap();
    assert_eq!(used(&ledger.provider_usage().unwrap()), [(None, Some(10))]);
}

#[test]
fn no_turn_of_any_kind_starts_on_an_account_being_removed() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let claude = AgentChatProvider::Claude;
    let id = add(&ledger, claude, "work");
    create(&ledger, "chat", claude, Some(&id)).unwrap();
    create(&ledger, "other", claude, None).unwrap();
    remove(&ledger, &id).unwrap();
    let started = |key: &str| {
        let run_id = format!("{key}-run-0");
        [
            code(ledger.save_agent_chat_prompt(&prompt_for(key))),
            code(ledger.start_provider_turn(key, &run_id, EPOCH)),
            code(ledger.create_turn(&TurnRecord {
                turn_id: format!("turn-{key}"),
                conversation_id: key.into(),
                run_id: run_id.clone(),
                sequence: 9,
                phase: DurableTurnPhase::Active,
            })),
            code(ledger.save_conversation_prompt(&ConversationPrompt {
                message_id: format!("message-{key}"),
                turn_id: format!("saved-{key}"),
                conversation_id: key.into(),
                run_id,
                text: "hello".into(),
            })),
        ]
    };
    assert_eq!(started("chat"), ["providerAccountRemoved"; 4]);
    assert_eq!(started("other"), ["accepted"; 4]);
}

#[test]
fn a_retry_after_a_restart_returns_the_original_result() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let receipt = |name: &str| ReceiptId(name.into());
    let claude = AgentChatProvider::Claude;
    let (added, renamed, removed) = {
        let ledger = SqliteLedger::open(&path).unwrap();
        let added = ledger
            .add_provider_account(&receipt("add"), EPOCH, claude, "Work")
            .unwrap();
        let id = added.1.account_id.clone();
        let renamed = ledger
            .rename_provider_account(&receipt("rename"), EPOCH, None, &id, "Client")
            .unwrap();
        let removed = ledger
            .begin_provider_account_removal(&receipt("remove"), EPOCH, &id)
            .unwrap();
        ledger
            .record_provider_account_sign_out(&id, ProviderAccountSignOut::NotConfirmed)
            .unwrap();
        (added, renamed, removed)
    };
    let ledger = SqliteLedger::open(&path).unwrap();
    ledger
        .lock()
        .unwrap()
        .execute("UPDATE host_state SET epoch = epoch + 1", [])
        .unwrap();
    let epoch = ledger.host_ingress().unwrap().epoch;
    assert_ne!(epoch, EPOCH);
    let id = &added.1.account_id;
    assert_eq!(
        ledger
            .add_provider_account(&receipt("add"), epoch, claude, "Work")
            .unwrap(),
        added
    );
    assert_eq!(
        ledger
            .rename_provider_account(&receipt("rename"), epoch, None, id, "Client")
            .unwrap(),
        renamed
    );
    assert_eq!(
        ledger
            .begin_provider_account_removal(&receipt("remove"), epoch, id)
            .unwrap(),
        removed
    );
    assert_eq!(
        ledger
            .record_provider_account_sign_out(id, ProviderAccountSignOut::SignedOut)
            .unwrap(),
        ProviderAccountSignOut::NotConfirmed
    );
    assert!(
        ledger
            .add_provider_account(&receipt("add"), epoch, claude, "Other")
            .is_err()
    );
}
