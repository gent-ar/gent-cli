use std::{fs, sync::Arc};

use gent_protocol::{ProviderAccountsFrame, ProviderAuthFrame};
use gent_types::{
    AgentChatProvider::{self, Claude, Codex},
    ProviderAccount, ProviderAccountSignOut, ProviderAuthLifecycle, ProviderAuthProvider,
    ReceiptId,
};

use super::{ProviderAccountHost, ProviderAccounts};
use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    provider_accounts::test_support::{FakeProviders, accounts, link_directory},
    provider_auth_api::StandaloneProviderAuthPort,
    runtime_facade::model_catalog::service::account_revision,
};

struct Fixture {
    host: Arc<ProviderAccountHost>,
    accounts: ProviderAccounts,
    providers: FakeProviders,
    data: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let data = tempfile::tempdir().unwrap();
    let providers = FakeProviders::install(data.path());
    let accounts = accounts(data.path());
    let auth = StandaloneProviderAuthPort::for_test(providers.executables());
    Fixture {
        host: Arc::new(ProviderAccountHost::new(accounts.clone(), auth, || {})),
        accounts,
        providers,
        data,
    }
}

impl Fixture {
    fn add(&self, provider: AgentChatProvider, label: &str) -> ProviderAccount {
        let reply = self
            .host
            .exchange(ProviderAccountsFrame::AddProviderAccount {
                request_id: "add".into(),
                receipt_id: ReceiptId(format!("add-{label}")),
                provider,
                label: label.into(),
            });
        let Ok(ProviderAccountsFrame::ProviderAccountSaved { account, .. }) = reply else {
            panic!("the account must be saved: {reply:?}");
        };
        account
    }

    fn sign_in(&self, account: &ProviderAccount) -> std::path::PathBuf {
        let home = self
            .accounts
            .home(account.provider, Some(&account.account_id))
            .unwrap();
        let home = home.directory().unwrap().to_path_buf();
        fs::write(home.join("signed-in"), "token-secret user@example.com").unwrap();
        home
    }

    fn auth(
        &self,
        account_id: &str,
        frame: ProviderAuthFrame,
    ) -> Result<ProviderAccountsFrame, AgentChatIntentError> {
        self.host.exchange(ProviderAccountsFrame::AccountAuth {
            account_id: account_id.into(),
            frame: Box::new(frame),
        })
    }

    fn lifecycle(&self, account: &ProviderAccount) -> ProviderAuthLifecycle {
        let provider = match account.provider {
            Claude => ProviderAuthProvider::Claude,
            _ => ProviderAuthProvider::Codex,
        };
        let reply = self.auth(&account.account_id, status(provider)).unwrap();
        let ProviderAccountsFrame::AccountAuth { account_id, frame } = reply else {
            panic!("the reply must name the account: {reply:?}");
        };
        let ProviderAuthFrame::Status { status, .. } = *frame else {
            panic!("status must answer with a status: {frame:?}");
        };
        assert_eq!(account_id, account.account_id);
        status.lifecycle
    }

    fn remove(&self, id: &str) -> Result<ProviderAccountsFrame, AgentChatIntentError> {
        self.host
            .exchange(ProviderAccountsFrame::RemoveProviderAccount {
                request_id: "remove".into(),
                receipt_id: ReceiptId(format!("remove-{id}")),
                account_id: id.into(),
            })
    }
}

fn status(provider: ProviderAuthProvider) -> ProviderAuthFrame {
    ProviderAuthFrame::StatusRequest {
        request_id: "status".into(),
        provider,
    }
}

#[test]
fn sign_in_state_and_every_auth_launch_belong_to_one_account() {
    let fixture = fixture();
    for provider in [Claude, Codex] {
        let signed_in = fixture.add(provider, &format!("{provider:?} work"));
        let signed_out = fixture.add(provider, &format!("{provider:?} home"));
        let home = fixture.sign_in(&signed_in);
        assert_eq!(
            fixture.lifecycle(&signed_in),
            ProviderAuthLifecycle::Authenticated
        );
        assert_eq!(
            fixture.lifecycle(&signed_out),
            ProviderAuthLifecycle::Unauthenticated
        );
        let homes = fixture
            .providers
            .launches()
            .into_iter()
            .filter(|launch| launch.home == home.to_string_lossy())
            .map(|launch| launch.arguments)
            .collect::<Vec<_>>();
        assert!(
            homes.iter().any(|arguments| arguments == "--version"),
            "{homes:?}"
        );
        assert!(
            homes.iter().any(|arguments| arguments.contains("status")),
            "{homes:?}"
        );
    }
}

#[test]
fn the_model_list_uses_the_sign_in_and_the_home_of_the_default_account() {
    let fixture = fixture();
    let auth = fixture.host.default_account_auth();
    for (provider, name) in [
        (Claude, ProviderAuthProvider::Claude),
        (Codex, ProviderAuthProvider::Codex),
    ] {
        let account = fixture.add(provider, &format!("{provider:?} work"));
        let home = fixture.sign_in(&account);
        let ready = || auth.check_status(name).lifecycle == ProviderAuthLifecycle::Authenticated;
        let listing_home = || fixture.accounts.default_home(provider).unwrap();
        let revision = || {
            account_revision(
                fixture.providers.executables().revision(provider),
                Some(&fixture.accounts),
                provider,
            )
        };
        let before = revision();
        assert!(!ready());
        assert_eq!(listing_home().directory(), None);
        fixture.accounts.make_default(provider, &account.account_id);
        assert!(ready());
        assert_eq!(listing_home().directory(), Some(home.as_path()));
        assert_ne!(revision(), before);
        fixture.remove(&account.account_id).unwrap();
        assert!(!ready());
        assert_eq!(listing_home().directory(), None);
    }
}

#[test]
fn auth_frames_name_the_right_provider_and_an_existing_account() {
    let fixture = fixture();
    let account = fixture.add(Claude, "Work");
    for (id, provider) in [
        (account.account_id.as_str(), ProviderAuthProvider::Codex),
        ("account-unknown", ProviderAuthProvider::Claude),
        ("../../escape", ProviderAuthProvider::Claude),
    ] {
        let error = fixture.auth(id, status(provider)).unwrap_err();
        assert_eq!(error.code, "providerAccountNotFound");
    }
    assert!(fixture.providers.launches().is_empty());
}

#[test]
fn removing_an_account_signs_it_out_and_deletes_only_its_directory() {
    let fixture = fixture();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "keep").unwrap();
    for provider in [Claude, Codex] {
        let removed = fixture.add(provider, &format!("{provider:?} gone"));
        let kept = fixture.add(provider, &format!("{provider:?} kept"));
        let (home, kept_home) = (fixture.sign_in(&removed), fixture.sign_in(&kept));
        link_directory(&home.join("skills"), outside.path());
        assert_eq!(
            fixture.lifecycle(&removed),
            ProviderAuthLifecycle::Authenticated
        );
        let first = fixture.remove(&removed.account_id).unwrap();
        assert_eq!(first, fixture.remove(&removed.account_id).unwrap());
        assert!(!home.exists());
        assert!(kept_home.join("signed-in").is_file());
        assert!(outside.path().join("keep").is_file());
        assert!(fixture.providers.launches().iter().any(|launch| {
            launch.home == home.to_string_lossy() && launch.arguments.contains("logout")
        }));
        assert_eq!(
            fixture.lifecycle(&kept),
            ProviderAuthLifecycle::Authenticated
        );
        for error in [
            fixture.auth(&removed.account_id, status(ProviderAuthProvider::Claude)),
            fixture.auth(&removed.account_id, status(ProviderAuthProvider::Codex)),
        ] {
            assert_eq!(error.unwrap_err().code, "providerAccountRemoved");
        }
    }
}

#[test]
fn an_account_whose_directory_became_a_link_can_still_be_removed() {
    let fixture = fixture();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("signed-in"), "keep").unwrap();
    let account = fixture.add(Claude, "Work");
    let home = fixture.sign_in(&account);
    fs::remove_dir_all(&home).unwrap();
    link_directory(&home, outside.path());
    fixture.remove(&account.account_id).unwrap();
    assert!(fs::symlink_metadata(&home).is_err());
    assert!(outside.path().join("signed-in").is_file());
}

fn sign_out_of(reply: &ProviderAccountsFrame) -> ProviderAccountSignOut {
    let ProviderAccountsFrame::ProviderAccountRemoved { sign_out, .. } = reply else {
        panic!("the removal must be answered: {reply:?}");
    };
    *sign_out
}

#[test]
fn a_removal_reports_the_observed_sign_out_and_a_replay_repeats_it() {
    let fixture = fixture();
    let fails = fixture.data.path().join("logout-fails");
    for provider in [Claude, Codex] {
        let refused = fixture.add(provider, &format!("{provider:?} refused"));
        let home = fixture.sign_in(&refused);
        fs::write(&fails, "").unwrap();
        let first = fixture.remove(&refused.account_id).unwrap();
        fs::remove_file(&fails).unwrap();
        assert_eq!(sign_out_of(&first), ProviderAccountSignOut::NotConfirmed);
        assert_eq!(first, fixture.remove(&refused.account_id).unwrap());
        assert!(!home.exists());
        let confirmed = fixture.add(provider, &format!("{provider:?} confirmed"));
        fixture.sign_in(&confirmed);
        assert_eq!(
            sign_out_of(&fixture.remove(&confirmed.account_id).unwrap()),
            ProviderAccountSignOut::SignedOut
        );
    }
}

#[test]
fn a_removal_without_the_provider_or_its_directory_is_not_confirmed() {
    let fixture = fixture();
    let missing = fixture.add(Claude, "missing");
    fs::remove_file(&fixture.providers.claude).unwrap();
    let linked = fixture.add(Codex, "linked");
    let home = fixture.sign_in(&linked);
    fs::remove_dir_all(&home).unwrap();
    link_directory(&home, tempfile::tempdir().unwrap().path());
    for account in [missing, linked] {
        assert_eq!(
            sign_out_of(&fixture.remove(&account.account_id).unwrap()),
            ProviderAccountSignOut::NotConfirmed
        );
    }
}

#[test]
fn a_failed_ordinary_sign_out_still_says_signed_in() {
    let fixture = fixture();
    let account = fixture.add(Codex, "Work");
    fixture.sign_in(&account);
    fs::write(fixture.data.path().join("logout-fails"), "").unwrap();
    let reply = fixture.auth(
        &account.account_id,
        ProviderAuthFrame::LogoutRequest {
            request_id: "logout".into(),
            provider: ProviderAuthProvider::Codex,
        },
    );
    let Ok(ProviderAccountsFrame::AccountAuth { frame, .. }) = reply else {
        panic!("{reply:?}");
    };
    let ProviderAuthFrame::Status { status, .. } = *frame else {
        panic!("{frame:?}");
    };
    assert_eq!(status.lifecycle, ProviderAuthLifecycle::Authenticated);
}

#[test]
fn a_removal_cancels_an_open_sign_in_and_blocks_nothing_else_while_it_signs_out() {
    let fixture = fixture();
    let account = fixture.add(Codex, "Work");
    let other = fixture.add(Codex, "Other");
    let offered = fixture.auth(
        &account.account_id,
        ProviderAuthFrame::LoginRequest {
            request_id: "login".into(),
            provider: ProviderAuthProvider::Codex,
        },
    );
    let Ok(ProviderAccountsFrame::AccountAuth { frame, .. }) = offered else {
        panic!("{offered:?}");
    };
    let ProviderAuthFrame::AskTool { challenge, .. } = *frame else {
        panic!("{frame:?}");
    };
    let held = fixture.host.auth(Codex, Some(&account.account_id)).unwrap();
    let select = ProviderAuthFrame::SelectMethod {
        request_id: "select".into(),
        selection: gent_types::ProviderAuthMethodSelection {
            challenge_id: challenge.challenge_id,
            method: gent_types::ProviderAuthMethod::AccountBrowser,
        },
    };
    let waits = fixture.data.path().join("logout-waits");
    fs::write(&waits, "").unwrap();
    let removal = {
        let (host, id) = (Arc::clone(&fixture.host), account.account_id.clone());
        std::thread::spawn(move || {
            host.exchange(ProviderAccountsFrame::RemoveProviderAccount {
                request_id: "remove".into(),
                receipt_id: ReceiptId("remove".into()),
                account_id: id,
            })
        })
    };
    while !fixture
        .providers
        .launches()
        .iter()
        .any(|launch| launch.arguments.contains("logout"))
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        fixture.lifecycle(&other),
        ProviderAuthLifecycle::Unauthenticated
    );
    for refused in [
        fixture.auth(&account.account_id, select.clone()),
        fixture.auth(
            &account.account_id,
            ProviderAuthFrame::LoginRequest {
                request_id: "again".into(),
                provider: ProviderAuthProvider::Codex,
            },
        ),
        fixture
            .host
            .exchange(ProviderAccountsFrame::RenameProviderAccount {
                request_id: "rename".into(),
                receipt_id: ReceiptId("rename".into()),
                provider: None,
                account_id: account.account_id.clone(),
                label: "New".into(),
            }),
    ] {
        assert_eq!(refused.unwrap_err().code, "providerAccountRemoved");
    }
    assert!(!removal.is_finished());
    assert!(crate::provider_auth_api::ProviderAuthPort::exchange(&held, select).is_err());
    fs::remove_file(&waits).unwrap();
    assert_eq!(
        sign_out_of(&removal.join().unwrap().unwrap()),
        ProviderAccountSignOut::SignedOut
    );
}

#[test]
fn a_removal_cut_off_by_a_crash_is_finished_at_the_next_start() {
    let fixture = fixture();
    let gone = fixture.add(Codex, "Gone");
    let kept = fixture.add(Codex, "Kept");
    let (home, kept_home) = (fixture.sign_in(&gone), fixture.sign_in(&kept));
    let ledger = &fixture.accounts.ledger;
    let receipt = ReceiptId(format!("remove-{}", gone.account_id));
    let epoch = gent_ports::Ledger::host_ingress(ledger).unwrap().epoch;
    ledger
        .begin_provider_account_removal(&receipt, epoch, &gone.account_id)
        .unwrap();
    let restarted = ProviderAccountHost::new(
        accounts(fixture.data.path()),
        StandaloneProviderAuthPort::for_test(fixture.providers.executables()),
        || {},
    );
    assert_eq!(
        restarted
            .auth(Codex, Some(&gone.account_id))
            .err()
            .map(|error| AgentChatIntentError::from(error).code),
        Some("providerAccountRemoved")
    );
    restarted.finish_removals();
    assert!(!home.exists());
    assert!(kept_home.join("signed-in").is_file());
    assert!(fixture.providers.launches().iter().any(|launch| {
        launch.home == home.to_string_lossy() && launch.arguments.contains("logout")
    }));
    assert_eq!(
        sign_out_of(&fixture.remove(&gone.account_id).unwrap()),
        ProviderAccountSignOut::SignedOut
    );
}

#[test]
fn a_stopping_daemon_leaves_the_sign_out_for_the_next_start() {
    let fixture = fixture();
    let account = fixture.add(Codex, "Work");
    let home = fixture.sign_in(&account);
    let control = crate::ordinary_lifecycle_control::OrdinaryLifecycleControl::new();
    control.request_shutdown();
    let stopping = ProviderAccountHost::new(
        fixture.accounts.clone(),
        StandaloneProviderAuthPort::new(fixture.providers.executables())
            .with_lifecycle_control(control),
        || {},
    );
    let frame = ProviderAccountsFrame::RemoveProviderAccount {
        request_id: "remove".into(),
        receipt_id: ReceiptId(format!("remove-{}", account.account_id)),
        account_id: account.account_id.clone(),
    };
    assert_eq!(
        stopping.exchange(frame).unwrap_err().code,
        "providerAccountUnavailable"
    );
    assert!(home.join("signed-in").is_file());
    assert_eq!(
        sign_out_of(&fixture.remove(&account.account_id).unwrap()),
        ProviderAccountSignOut::SignedOut
    );
}

#[test]
fn a_launch_racing_a_removal_either_blocks_it_or_is_refused() {
    let fixture = fixture();
    for round in 0..6 {
        let account = fixture.add(Codex, &format!("round {round}"));
        let home = fixture.sign_in(&account);
        let removal = {
            let (host, id) = (Arc::clone(&fixture.host), account.account_id.clone());
            std::thread::spawn(move || {
                host.exchange(ProviderAccountsFrame::RemoveProviderAccount {
                    request_id: "remove".into(),
                    receipt_id: ReceiptId(format!("race-{id}")),
                    account_id: id,
                })
            })
        };
        let mut refused = None;
        while !removal.is_finished() {
            match fixture.accounts.home(Codex, Some(&account.account_id)) {
                Ok(lease) => assert!(lease.directory().unwrap().is_dir()),
                Err(error) => refused = Some(AgentChatIntentError::from(error).code),
            }
        }
        removal.join().unwrap().unwrap();
        assert!(!home.exists());
        assert_eq!(
            refused.unwrap_or("providerAccountRemoved"),
            "providerAccountRemoved"
        );
        assert!(
            fixture
                .accounts
                .home(Codex, Some(&account.account_id))
                .is_err()
        );
        assert!(!home.exists());
    }
}

#[test]
fn no_frame_or_error_carries_a_path_a_token_or_an_address() {
    let fixture = fixture();
    let account = fixture.add(Claude, "Work");
    let home = fixture.sign_in(&account);
    let held = fixture
        .accounts
        .home(Claude, Some(&account.account_id))
        .unwrap();
    let mut said = vec![
        format!(
            "{:?}",
            fixture.auth(&account.account_id, status(ProviderAuthProvider::Claude))
        ),
        format!(
            "{:?}",
            fixture.auth("missing", status(ProviderAuthProvider::Claude))
        ),
        format!("{:?}", fixture.remove(&account.account_id)),
        format!(
            "{:?}",
            fixture
                .host
                .exchange(ProviderAccountsFrame::ListProviderAccounts {
                    request_id: "list".into(),
                })
        ),
    ];
    drop(held);
    said.push(format!("{:?}", fixture.remove(&account.account_id)));
    let data = fixture.data.path().to_string_lossy().into_owned();
    for text in said {
        let plain = text.replace("\\\\", "\\");
        for secret in [
            "secret",
            "example.com",
            data.as_str(),
            &home.to_string_lossy(),
        ] {
            assert!(!plain.contains(secret), "{plain}");
        }
    }
}

#[cfg(windows)]
#[test]
fn signing_out_of_any_account_drops_the_credentials_held_in_memory() {
    let fixture = fixture();
    let added = fixture.add(Codex, "work");
    for account_id in ["default", &added.account_id] {
        let before = crate::provider_egress::credential_generation();
        fixture
            .auth(
                account_id,
                ProviderAuthFrame::LogoutRequest {
                    request_id: "logout".into(),
                    provider: ProviderAuthProvider::Codex,
                },
            )
            .unwrap();
        assert!(crate::provider_egress::credential_generation() > before);
    }
}
