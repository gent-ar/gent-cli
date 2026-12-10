use std::collections::BTreeMap;

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde_json::{Value, json};

use super::{PublishedCatalogError, PublishedCatalogOutcome, PublishedLocalModelCatalog, verify};
use crate::{
    local_model_catalog::{LocalModelCatalog, LocalModelCatalogError},
    local_model_provisioning::LocalModelProvisioner,
    standalone_authority_release::root_signature::RootSignatureError,
};

const ROOT: [u8; 32] = [31; 32];

fn roots() -> BTreeMap<String, VerifyingKey> {
    BTreeMap::from([(
        "root".to_owned(),
        SigningKey::from_bytes(&ROOT).verifying_key(),
    )])
}

fn payload(revision: u64) -> Value {
    let mut payload: Value = serde_json::from_str(include_str!("../models.json")).unwrap();
    payload["revision"] = json!(revision);
    payload
}

fn signed(signer: [u8; 32], payload: &Value) -> Vec<u8> {
    let signature = SigningKey::from_bytes(&signer).sign(&serde_json::to_vec(payload).unwrap());
    serde_json::to_vec(&json!({
        "key_id": "root",
        "payload": payload,
        "signature_hex": hex::encode(signature.to_bytes())
    }))
    .unwrap()
}

fn published() -> (
    tempfile::TempDir,
    LocalModelProvisioner,
    PublishedLocalModelCatalog,
) {
    let data = tempfile::tempdir().unwrap();
    let provisioner =
        LocalModelProvisioner::new(data.path(), LocalModelCatalog::shipped().unwrap());
    let published =
        PublishedLocalModelCatalog::new("http://127.0.0.1:9/none", roots(), provisioner.clone());
    (data, provisioner, published)
}

#[test]
fn a_newer_signed_catalog_applies_without_a_restart_and_is_adopted_on_the_next_start() {
    let (data, provisioner, published) = published();
    let shipped = provisioner.catalogue().revision();
    let mut newer = payload(shipped + 1);
    newer["models"][0]["label"] = json!("Renamed by the published catalog");
    assert_eq!(
        published.accept(&signed(ROOT, &newer)).unwrap(),
        PublishedCatalogOutcome::Applied {
            revision: shipped + 1
        }
    );
    assert_eq!(provisioner.catalogue().revision(), shipped + 1);
    assert_eq!(
        provisioner.catalogue().models()[0].label,
        "Renamed by the published catalog"
    );

    let restarted = LocalModelProvisioner::new(data.path(), LocalModelCatalog::shipped().unwrap());
    PublishedLocalModelCatalog::new("http://127.0.0.1:9/none", roots(), restarted.clone())
        .adopt_stored();
    assert_eq!(restarted.catalogue().revision(), shipped + 1);
}

#[test]
fn unsigned_foreign_and_altered_catalogs_are_refused_and_the_current_one_stays() {
    let (_data, provisioner, published) = published();
    let revision = provisioner.catalogue().revision() + 1;
    let unsigned = serde_json::to_vec(&payload(revision)).unwrap();
    assert!(matches!(
        published.accept(&unsigned),
        Err(PublishedCatalogError::Malformed)
    ));
    assert!(matches!(
        published.accept(&signed([9; 32], &payload(revision))),
        Err(PublishedCatalogError::Signature(
            RootSignatureError::InvalidSignature
        ))
    ));
    let mut altered: Value = serde_json::from_slice(&signed(ROOT, &payload(revision))).unwrap();
    altered["payload"]["models"][0]["files"][0]["sha256"] = json!("b".repeat(64));
    assert!(matches!(
        published.accept(&serde_json::to_vec(&altered).unwrap()),
        Err(PublishedCatalogError::Signature(
            RootSignatureError::InvalidSignature
        ))
    ));
    let mut foreign: Value = serde_json::from_slice(&signed(ROOT, &payload(revision))).unwrap();
    foreign["key_id"] = json!("other");
    assert!(matches!(
        published.accept(&serde_json::to_vec(&foreign).unwrap()),
        Err(PublishedCatalogError::Signature(
            RootSignatureError::UnknownSigner
        ))
    ));
    assert_eq!(
        provisioner.catalogue(),
        LocalModelCatalog::shipped().unwrap()
    );
}

#[test]
fn a_replayed_older_catalog_is_refused_and_the_same_revision_is_current() {
    let (_data, provisioner, published) = published();
    let shipped = provisioner.catalogue().revision();
    published
        .accept(&signed(ROOT, &payload(shipped + 2)))
        .unwrap();
    assert!(matches!(
        published.accept(&signed(ROOT, &payload(shipped + 1))),
        Err(PublishedCatalogError::Replayed { offered, active }) if offered == shipped + 1 && active == shipped + 2
    ));
    assert_eq!(
        published
            .accept(&signed(ROOT, &payload(shipped + 2)))
            .unwrap(),
        PublishedCatalogOutcome::Current
    );
    assert_eq!(provisioner.catalogue().revision(), shipped + 2);
}

#[test]
fn a_signed_catalog_whose_template_does_not_match_its_hash_is_refused() {
    let (_data, provisioner, published) = published();
    let mut tampered = payload(provisioner.catalogue().revision() + 1);
    let templated = tampered["models"]
        .as_array()
        .unwrap()
        .iter()
        .position(|model| model.get("chat_template").is_some())
        .unwrap();
    let file = tampered["models"][templated]["chat_template"]["file"].clone();
    tampered["templates"] = json!({ file.as_str().unwrap(): "{{ messages }}" });
    let id = tampered["models"][templated]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(matches!(
        published.accept(&signed(ROOT, &tampered)),
        Err(PublishedCatalogError::Invalid(LocalModelCatalogError::TemplateMismatch(model))) if model == id
    ));
}

#[test]
fn the_catalog_signed_by_the_release_tool_verifies_in_gentd() {
    let fixture: Value =
        serde_json::from_str(include_str!("../testdata/local-model-catalog-signed.json")).unwrap();
    let public = hex::decode(fixture["public_key_hex"].as_str().unwrap()).unwrap();
    let roots = BTreeMap::from([(
        "test-root".to_owned(),
        VerifyingKey::from_bytes(public.as_slice().try_into().unwrap()).unwrap(),
    )]);
    let document = serde_json::to_vec(&fixture["document"]).unwrap();
    let catalog = verify(&document, &roots).unwrap();
    assert!(
        catalog
            .models()
            .iter()
            .any(|model| model.chat_template.is_some())
    );
}
