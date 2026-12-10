use serde_json::{Value, json};

use super::{PACKAGED_LLAMA_BUILD, current_target};
use crate::local_model_catalog::{LocalModelCatalog, LocalModelCatalogError};

const SHA: &str = "36bbe50ed96841d10443bcb670d6554f0a34b761be67ec9c4a8ad2c0c44ca42c";

fn model(id: &str, requires: Option<u32>) -> Value {
    let mut model = json!({
        "id": id, "label": "Model", "provider_model_id": id,
        "files": [{"huggingface_url": format!("https://huggingface.co/gent/m/resolve/0123456789abcdef0123456789abcdef01234567/{id}.gguf"),
            "local_filename": format!("{id}.gguf"), "size_bytes": 5, "sha256": SHA}],
        "context_tokens": 8192, "min_memory_bytes": 4096, "recommended_memory_bytes": 8192,
        "agent_profile": "full"
    });
    if let Some(build) = requires {
        model["requires_llama_build"] = json!(build);
    }
    model
}

fn archive(build: u32, name: &str) -> Value {
    json!({"url": format!("https://github.com/ggml-org/llama.cpp/releases/download/b{build}/{name}"),
        "sha256": SHA, "size_bytes": 10})
}

fn catalog(
    targets: Value,
    models: Vec<Value>,
) -> Result<LocalModelCatalog, LocalModelCatalogError> {
    LocalModelCatalog::from_value(json!({
        "revision": 2,
        "llama_cpp": {"build": 13_146, "targets": targets},
        "models": models
    }))
}

fn this_target(archives: Vec<Value>) -> Value {
    json!({ current_target().unwrap(): archives })
}

#[test]
fn only_models_newer_than_the_packaged_build_select_the_catalog_runtime() {
    let catalog = catalog(
        this_target(vec![
            archive(13_146, "llama.zip"),
            archive(13_146, "cudart.zip"),
        ]),
        vec![
            model("packaged", None),
            model("old-enough", Some(PACKAGED_LLAMA_BUILD)),
            model("needs-new", Some(13_000)),
        ],
    )
    .unwrap();
    assert_eq!(catalog.model("packaged").unwrap().llama_runtime, None);
    assert_eq!(catalog.model("old-enough").unwrap().llama_runtime, None);
    let runtime = catalog
        .model("needs-new")
        .unwrap()
        .llama_runtime
        .clone()
        .unwrap();
    assert_eq!(runtime.build, 13_146);
    assert_eq!(runtime.archives.len(), 2);
}

#[test]
fn a_model_whose_runtime_has_no_build_for_this_host_is_not_listed() {
    let catalog = catalog(
        json!({"riscv64-unknown-none": [archive(13_146, "llama.zip")]}),
        vec![model("packaged", None), model("needs-new", Some(13_000))],
    )
    .unwrap();
    assert!(catalog.model("packaged").is_some());
    assert!(catalog.model("needs-new").is_none());
}

#[test]
fn refuses_builds_older_than_a_model_needs_and_archives_from_other_origins() {
    assert_eq!(
        catalog(
            this_target(vec![archive(13_146, "llama.zip")]),
            vec![model("needs-newer", Some(14_000))]
        ),
        Err(LocalModelCatalogError::InvalidRecord("needs-newer".into()))
    );
    let mut foreign = archive(13_146, "llama.zip");
    foreign["url"] = json!("https://example.test/b13146/llama.zip");
    assert_eq!(
        catalog(this_target(vec![foreign]), vec![model("packaged", None)]),
        Err(LocalModelCatalogError::InvalidLlamaRelease)
    );
    assert_eq!(
        catalog(
            this_target(vec![archive(13_000, "llama.zip")]),
            vec![model("packaged", None)]
        ),
        Err(LocalModelCatalogError::InvalidLlamaRelease)
    );
    assert_eq!(
        catalog(
            this_target(vec![archive(13_146, "../llama.zip")]),
            vec![model("packaged", None)]
        ),
        Err(LocalModelCatalogError::InvalidLlamaRelease)
    );
}

#[test]
fn each_archive_set_installs_into_its_own_directory() {
    let first = catalog(
        this_target(vec![archive(13_146, "llama.zip")]),
        vec![model("needs-new", Some(13_000))],
    )
    .unwrap();
    let mut changed = archive(13_146, "llama.zip");
    changed["sha256"] = json!("a".repeat(64));
    let second = catalog(
        this_target(vec![changed]),
        vec![model("needs-new", Some(13_000))],
    )
    .unwrap();
    let data = std::path::Path::new("/data");
    let directory = |catalog: &LocalModelCatalog| {
        catalog.models()[0]
            .llama_runtime
            .as_ref()
            .unwrap()
            .directory(data)
    };
    assert_ne!(directory(&first), directory(&second));
    assert!(directory(&first).starts_with(data.join("llama-cpp")));
}

#[test]
fn the_packaged_build_matches_the_pinned_release_runtime() {
    let pins: Value = serde_json::from_str(include_str!(
        "../../../fixtures/provider-contracts/pins.json"
    ))
    .unwrap();
    let tag = pins
        .pointer("/runtimes/llama_cpp/release_tag")
        .and_then(Value::as_str)
        .unwrap();
    assert_eq!(tag, format!("b{PACKAGED_LLAMA_BUILD}"));
}
