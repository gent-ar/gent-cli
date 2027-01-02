use std::sync::Arc;

use gent_protocol::{
    PROVIDER_ACCOUNTS_CAPABILITY, PROVIDER_AUTH_LOGOUT_CAPABILITY,
    PROVIDER_DEFAULT_ACCOUNT_CAPABILITY, PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY,
    read_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::{Value, json};

use super::dispatch;
use crate::{
    CompatibilityAssessment, build_runtime,
    provider_accounts::{host::ProviderAccountHost, test_support::accounts},
    provider_auth_api::StandaloneProviderAuthPort,
    provider_executables::ProviderExecutables,
    runtime_facade::RuntimeFacade,
};

fn runtime(data: &std::path::Path) -> RuntimeFacade {
    let auth = StandaloneProviderAuthPort::for_test(ProviderExecutables::explicit(None, None));
    build_runtime(
        data,
        &gent_runtime::catalog::RuntimeCapabilityProfile::default(),
        CompatibilityAssessment::default(),
    )
    .unwrap()
    .with_provider_accounts(ProviderAccountHost::new(accounts(data), auth, || {}))
}

async fn ask(runtime: &RuntimeFacade, capabilities: &[&str], frame: Value) -> Option<Value> {
    let (mut client, mut server) = tokio::io::duplex(64 * 1024);
    let capabilities = CapabilitySet(capabilities.iter().map(|name| (*name).into()).collect());
    let handled = dispatch(&mut server, runtime, &capabilities, &frame)
        .await
        .unwrap();
    if !handled {
        return None;
    }
    Some(read_json_frame(&mut client).await.unwrap())
}

const NEGOTIATED: &[&str] = &[PROVIDER_ACCOUNTS_CAPABILITY];

fn add(label: &str) -> Value {
    json!({"type":"addProviderAccount","body":{"requestId":"add","receiptId":format!("add-{label}"),
        "provider":"claude","label":label}})
}

#[tokio::test]
async fn accounts_are_added_renamed_listed_and_removed_over_the_wire() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    let saved = ask(&runtime, NEGOTIATED, add("Work")).await.unwrap();
    assert_eq!(saved["type"], "providerAccountSaved");
    let id = saved["body"]["account"]["accountId"].clone();
    let renamed = ask(
        &runtime,
        NEGOTIATED,
        json!({"type":"renameProviderAccount","body":{"requestId":"rename","receiptId":"rename",
            "accountId":id,"label":"Client"}}),
    )
    .await
    .unwrap();
    assert_eq!(renamed["body"]["account"]["label"], "Client");
    let list = json!({"type":"listProviderAccounts","body":{"requestId":"list"}});
    let listed = ask(&runtime, NEGOTIATED, list.clone()).await.unwrap();
    assert_eq!(
        listed,
        json!({"type":"providerAccounts","body":{"requestId":"list",
            "accounts":[renamed["body"]["account"]]}})
    );
    let removed = ask(
        &runtime,
        NEGOTIATED,
        json!({"type":"removeProviderAccount","body":{"requestId":"remove","receiptId":"remove",
            "accountId":id}}),
    )
    .await
    .unwrap();
    assert_eq!(
        (&removed["type"], &removed["body"]["accountId"]),
        (&json!("providerAccountRemoved"), &id)
    );
    let listed = ask(&runtime, NEGOTIATED, list).await.unwrap();
    assert_eq!(listed["body"]["accounts"], json!([]));
}

#[tokio::test]
async fn the_default_account_is_set_and_listed_only_with_its_capability() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    let saved = ask(&runtime, NEGOTIATED, add("Work")).await.unwrap();
    let id = saved["body"]["account"]["accountId"].clone();
    let set = json!({"type":"setDefaultProviderAccount","body":{"requestId":"set","receiptId":"set",
        "provider":"claude","accountId":id}});
    let list = json!({"type":"listProviderAccounts","body":{"requestId":"list"}});
    let allowed = &[
        PROVIDER_ACCOUNTS_CAPABILITY,
        PROVIDER_DEFAULT_ACCOUNT_CAPABILITY,
    ];
    assert_eq!(ask(&runtime, NEGOTIATED, set.clone()).await, None);
    let listed = ask(&runtime, allowed, list.clone()).await.unwrap();
    assert_eq!(listed["body"]["defaults"], json!({}));
    let reply = ask(&runtime, allowed, set).await.unwrap();
    assert_eq!(
        (&reply["type"], &reply["body"]["accountId"]),
        (&json!("defaultProviderAccountSet"), &id)
    );
    let listed = ask(&runtime, allowed, list.clone()).await.unwrap();
    assert_eq!(listed["body"]["defaults"], json!({"claude": id}));
    let listed = ask(&runtime, NEGOTIATED, list).await.unwrap();
    assert!(listed["body"].get("defaults").is_none(), "{listed}");
}

#[tokio::test]
async fn the_original_login_is_renamed_and_listed_only_with_its_capability() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    let rename = json!({"type":"renameProviderAccount","body":{"requestId":"rename",
        "receiptId":"rename","provider":"codex","accountId":"default","label":"Personal"}});
    let list = json!({"type":"listProviderAccounts","body":{"requestId":"list"}});
    let allowed = &[
        PROVIDER_ACCOUNTS_CAPABILITY,
        PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY,
    ];
    let empty = json!({"type":"providerAccounts","body":{"requestId":"list","accounts":[]}});
    assert_eq!(ask(&runtime, NEGOTIATED, rename.clone()).await, None);
    assert_eq!(
        ask(&runtime, allowed, list.clone()).await,
        Some(empty.clone())
    );
    let reply = ask(&runtime, allowed, rename).await.unwrap();
    assert_eq!(
        (&reply["type"], &reply["body"]["account"]),
        (
            &json!("providerAccountSaved"),
            &json!({"accountId":"default","provider":"codex","label":"Personal","createdAtUnixMs":0})
        )
    );
    let listed = ask(&runtime, allowed, list.clone()).await.unwrap();
    assert_eq!(
        listed["body"],
        json!({"requestId":"list","accounts":[],"standardLabels":{"codex":"Personal"}})
    );
    assert_eq!(ask(&runtime, NEGOTIATED, list).await, Some(empty));
}

#[tokio::test]
async fn account_frames_need_their_capability_and_keep_the_auth_checks() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path());
    assert_eq!(ask(&runtime, &[], add("Work")).await, None);
    let auth =
        |frame: Value| json!({"type":"accountAuth","body":{"accountId":"default","frame":frame}});
    let logout =
        auth(json!({"type":"logoutRequest","body":{"requestId":"out","provider":"claude"}}));
    let reply = ask(&runtime, NEGOTIATED, logout.clone()).await.unwrap();
    assert_eq!(reply["body"]["code"], "unsupportedCapability", "{reply}");
    let allowed = [
        PROVIDER_ACCOUNTS_CAPABILITY,
        PROVIDER_AUTH_LOGOUT_CAPABILITY,
    ];
    let reply = ask(&runtime, &allowed, logout).await.unwrap();
    assert_eq!(reply["body"]["accountId"], "default", "{reply}");
    let unnamed = auth(json!({"type":"statusRequest","body":{"requestId":"","provider":"claude"}}));
    let reply = ask(&runtime, NEGOTIATED, unnamed).await.unwrap();
    assert_eq!(reply["body"]["code"], "invalidProviderAuth", "{reply}");
}

#[tokio::test]
async fn refusals_carry_their_typed_code() {
    let data = tempfile::tempdir().unwrap();
    let runtime = Arc::new(runtime(data.path()));
    let long = "x".repeat(65);
    let reply = ask(&runtime, NEGOTIATED, add(&long)).await.unwrap();
    assert_eq!(
        reply["body"]["code"], "providerAccountLabelInvalid",
        "{reply}"
    );
    for index in 0..8 {
        ask(&runtime, NEGOTIATED, add(&format!("{index}")))
            .await
            .unwrap();
    }
    let reply = ask(&runtime, NEGOTIATED, add("ninth")).await.unwrap();
    assert_eq!(
        reply["body"]["code"], "providerAccountLimitReached",
        "{reply}"
    );
}
