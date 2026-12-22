use std::fs;

use gent_types::AgentChatProvider::Claude;

use super::{super::test_support::link_directory, contains, delete, prepare};

#[test]
fn an_account_directory_stays_inside_the_accounts_root() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().join("accounts");
    let home = prepare(&root, Claude, "account-1").unwrap();
    assert_eq!(home, root.join("claude").join("account-1"));
    for name in [
        "",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "a.b",
        "account-1/../../x",
        "a\0",
    ] {
        assert!(prepare(&root, Claude, name).is_err(), "{name:?}");
        assert!(delete(&root, Claude, name).is_err(), "{name:?}");
    }
    assert!(home.is_dir());
}

#[test]
fn deleting_an_account_never_follows_a_link_inside_it() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "keep").unwrap();
    let root = data.path().join("accounts");
    let home = prepare(&root, Claude, "account-1").unwrap();
    fs::create_dir(home.join("projects")).unwrap();
    link_directory(&home.join("projects/linked"), outside.path());
    link_directory(&home.join("skills"), outside.path());
    delete(&root, Claude, "account-1").unwrap();
    assert!(!home.exists());
    assert!(outside.path().join("keep").is_file());
    delete(&root, Claude, "account-1").unwrap();
}

#[test]
fn an_account_directory_replaced_by_a_link_is_never_used_and_only_the_link_is_deleted() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "keep").unwrap();
    let root = data.path().join("accounts");
    let home = prepare(&root, Claude, "account-1").unwrap();
    fs::remove_dir(&home).unwrap();
    link_directory(&home, outside.path());
    assert!(prepare(&root, Claude, "account-1").is_err());
    delete(&root, Claude, "account-1").unwrap();
    assert!(fs::symlink_metadata(&home).is_err());
    assert!(outside.path().join("keep").is_file());
}

#[test]
fn a_linked_accounts_root_or_provider_directory_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("account-1")).unwrap();
    fs::create_dir_all(outside.path().join("claude/account-1")).unwrap();
    let linked_root = data.path().join("linked");
    link_directory(&linked_root, outside.path());
    let root = data.path().join("accounts");
    fs::create_dir(&root).unwrap();
    link_directory(&root.join("claude"), outside.path());
    for root in [linked_root, root] {
        assert!(prepare(&root, Claude, "account-1").is_err());
        assert!(delete(&root, Claude, "account-1").is_err());
    }
    assert!(outside.path().join("account-1").is_dir());
    assert!(outside.path().join("claude/account-1").is_dir());
}

#[test]
fn containment_sees_through_links_and_missing_directories() {
    let data = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let missing = data.path().join("accounts/claude/account-1");
    assert!(contains(data.path(), &missing));
    assert!(!contains(other.path(), &missing));
    let alias = other.path().join("alias");
    link_directory(&alias, data.path());
    assert!(contains(&alias, &missing));
}
