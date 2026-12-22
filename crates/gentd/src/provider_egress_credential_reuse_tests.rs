use std::{
    cell::Cell,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use gent_drivers::ProviderHome;
use gent_types::RunVersionLock;

use super::{CredentialKey, CredentialReuse, EgressError};

static UNCHANGED: AtomicU64 = AtomicU64::new(0);

fn lock(executable: &str) -> RunVersionLock {
    RunVersionLock {
        provider: "codex".into(),
        canonical_path: executable.into(),
        file_identity: "file".into(),
        digest_sha256: "digest".into(),
        version: "1".into(),
        compatibility_entry: "entry".into(),
    }
}

fn key(executable: &str) -> CredentialKey {
    CredentialKey::new(&lock(executable), Path::new("work"), &ProviderHome::Default)
}

#[test]
fn no_credential_is_reused_by_another_account() {
    let reuse = CredentialReuse::new(&UNCHANGED);
    let hour = |_: &&str| Duration::from_secs(3600);
    let homes = [
        ("default", ProviderHome::Default),
        ("one", ProviderHome::Account(Path::new("one").into())),
        ("two", ProviderHome::Account(Path::new("two").into())),
    ];
    for (name, home) in &homes {
        let key = CredentialKey::new(&lock("codex"), Path::new("work"), home);
        assert_eq!(reuse.resolve(key, hour, || Ok(*name)).unwrap(), *name);
    }
    for (name, home) in &homes {
        let key = CredentialKey::new(&lock("codex"), Path::new("work"), home);
        assert_eq!(reuse.resolve(key, hour, || Ok("probed")).unwrap(), *name);
    }
}

#[test]
fn a_resolved_credential_is_reused_for_the_same_key_within_its_validity() {
    let reuse = CredentialReuse::new(&UNCHANGED);
    let probes = Cell::new(0);
    let probe = || {
        probes.set(probes.get() + 1);
        Ok(probes.get())
    };
    let first = reuse.resolve(key("lock"), |_| Duration::from_secs(60), probe);
    let second = reuse.resolve(key("lock"), |_| Duration::from_secs(60), probe);
    let other = reuse.resolve(key("other"), |_| Duration::from_secs(60), probe);
    assert_eq!((first.unwrap(), second.unwrap(), other.unwrap()), (1, 1, 2));
}

#[test]
fn an_expired_credential_is_resolved_again() {
    let reuse = CredentialReuse::new(&UNCHANGED);
    let probes = Cell::new(0);
    let probe = || {
        probes.set(probes.get() + 1);
        Ok(probes.get())
    };
    reuse
        .resolve(key("lock"), |_| Duration::ZERO, probe)
        .unwrap();
    let again = reuse.resolve(key("lock"), |_| Duration::ZERO, probe);
    assert_eq!(again.unwrap(), 2);
}

#[test]
fn a_failed_resolution_is_never_reused() {
    let reuse = CredentialReuse::<u32>::new(&UNCHANGED);
    assert!(
        reuse
            .resolve(
                key("lock"),
                |_| Duration::from_secs(60),
                || { Err(EgressError::Authentication) }
            )
            .is_err()
    );
    let next = reuse.resolve(key("lock"), |_| Duration::from_secs(60), || Ok(7));
    assert_eq!(next.unwrap(), 7);
}

#[test]
fn signing_out_forgets_every_resolved_credential_also_one_still_being_resolved() {
    static SIGN_OUTS: AtomicU64 = AtomicU64::new(0);
    let reuse = CredentialReuse::new(&SIGN_OUTS);
    let hour = |_: &u32| Duration::from_secs(3600);
    assert_eq!(reuse.resolve(key("a"), hour, || Ok(1)).unwrap(), 1);
    SIGN_OUTS.fetch_add(1, Ordering::AcqRel);
    let during = || {
        SIGN_OUTS.fetch_add(1, Ordering::AcqRel);
        Ok(2)
    };
    assert_eq!(reuse.resolve(key("a"), hour, during).unwrap(), 2);
    assert_eq!(reuse.resolve(key("a"), hour, || Ok(3)).unwrap(), 3);
}
