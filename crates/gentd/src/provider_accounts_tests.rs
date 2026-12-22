use std::path::Path;

use gent_drivers::ProviderHome;
use gent_types::{
    AgentChatProvider::{Claude, Codex},
    AgentChatRejection, HostEpoch, ReceiptId,
};

use super::{
    ProviderAccountError, account_home,
    test_support::{accounts, add},
};

#[test]
fn the_default_account_has_no_directory_and_creates_none() {
    let data = tempfile::tempdir().unwrap();
    let accounts = accounts(data.path());
    for id in [None, Some("default")] {
        assert_eq!(accounts.home(Claude, id).unwrap(), ProviderHome::Default);
    }
    assert_eq!(
        account_home(None, Codex, None, None).unwrap(),
        ProviderHome::Default
    );
    assert!(!data.path().join("accounts").exists());
}

#[test]
fn each_account_has_its_own_home_and_never_another_providers() {
    let data = tempfile::tempdir().unwrap();
    let accounts = accounts(data.path());
    let (work, home) = (
        add(&accounts, Claude, "Work"),
        add(&accounts, Claude, "Home"),
    );
    let first = accounts.home(Claude, Some(&work)).unwrap();
    assert_eq!(first, accounts.home(Claude, Some(&work)).unwrap());
    assert_ne!(first, accounts.home(Claude, Some(&home)).unwrap());
    assert_eq!(
        first.directory().unwrap(),
        data.path().join("accounts/claude").join(&work)
    );
    for (provider, id) in [
        (Codex, work.as_str()),
        (Claude, "account-unknown"),
        (Claude, ".."),
    ] {
        assert!(matches!(
            accounts.home(provider, Some(id)),
            Err(ProviderAccountError::Rejected(
                AgentChatRejection::ProviderAccountNotFound
            ))
        ));
    }
}

#[test]
fn a_run_with_a_missing_account_fails_and_never_gets_the_default_home() {
    let data = tempfile::tempdir().unwrap();
    let accounts = accounts(data.path());
    let id = add(&accounts, Claude, "Work");
    accounts
        .ledger
        .begin_provider_account_removal(&ReceiptId("remove".into()), HostEpoch(1), &id)
        .unwrap();
    let error = account_home(Some(&accounts), Claude, Some(&id), None).unwrap_err();
    assert!(matches!(
        error,
        ProviderAccountError::Rejected(AgentChatRejection::ProviderAccountRemoved)
    ));
    assert!(account_home(None, Claude, Some(&id), None).is_err());
}

#[test]
fn an_account_is_refused_in_a_workspace_that_contains_its_home() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let accounts = accounts(data.path());
    let id = add(&accounts, Claude, "Work");
    let refused = |path: &Path| {
        matches!(
            account_home(Some(&accounts), Claude, Some(&id), Some(path)),
            Err(ProviderAccountError::Rejected(
                AgentChatRejection::ProviderAccountInsideWorkspace
            ))
        ) && accounts
            .require_usable(Claude, Some(&id), Some(path))
            .is_err()
    };
    assert!(refused(data.path()));
    assert!(!refused(workspace.path()));
    assert_eq!(
        account_home(Some(&accounts), Claude, None, Some(data.path())).unwrap(),
        ProviderHome::Default
    );
}

#[test]
fn no_account_works_in_a_workspace_inside_the_accounts() {
    let data = tempfile::tempdir().unwrap();
    let accounts = accounts(data.path());
    let id = add(&accounts, Claude, "Work");
    let home = accounts.home(Claude, Some(&id)).unwrap();
    let root = data.path().join("accounts");
    for workspace in [root.as_path(), home.directory().unwrap()] {
        for account in [None, Some("default"), Some(id.as_str())] {
            assert!(matches!(
                account_home(Some(&accounts), Claude, account, Some(workspace)),
                Err(ProviderAccountError::Rejected(
                    AgentChatRejection::WorkspaceInsideProviderAccounts
                ))
            ));
        }
    }
}

#[test]
fn an_account_never_starts_without_the_rules_of_the_user() {
    let data = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let mut accounts = accounts(data.path());
    accounts.user.claude = Some(user.path().into());
    let id = add(&accounts, Claude, "Work");
    std::fs::write(user.path().join("settings.json"), "{\"permissions\":").unwrap();
    assert!(matches!(
        account_home(Some(&accounts), Claude, Some(&id), None),
        Err(ProviderAccountError::Settings)
    ));
    assert_eq!(
        account_home(Some(&accounts), Claude, None, None).unwrap(),
        ProviderHome::Default
    );
    std::fs::write(user.path().join("settings.json"), "{}").unwrap();
    assert!(account_home(Some(&accounts), Claude, Some(&id), None).is_ok());
}
