use serde_json::{Value, json};

use super::{LocalAgentProfile, LocalModelCatalog, LocalModelCatalogError};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn record(id: &str, file: &str) -> Value {
    json!({
        "id": id, "label": "Model", "provider_model_id": id,
        "files": [{"huggingface_url": format!("https://huggingface.co/a/b/resolve/0123456789abcdef0123456789abcdef01234567/{file}"),
            "local_filename": file, "size_bytes": 1, "sha256": SHA}],
        "context_tokens": 8192, "min_memory_bytes": 4096, "recommended_memory_bytes": 8192,
        "agent_profile": "full"
    })
}

fn parse(models: Vec<Value>) -> Result<LocalModelCatalog, LocalModelCatalogError> {
    LocalModelCatalog::from_value(json!({ "models": models }))
}

#[test]
fn shipped_catalogue_is_strict_and_queryable() {
    let catalogue = LocalModelCatalog::shipped().unwrap();
    let qwen3 = Some("qwen3-tool-use.jinja");
    let new = Some(13_146);
    assert_eq!(
        catalogue
            .models()
            .iter()
            .map(|model| (
                model.id.as_str(),
                model.agent_profile,
                model
                    .chat_template
                    .as_ref()
                    .map(|template| template.file.as_str()),
                model.reasoning_efforts.is_some(),
                model.llama_runtime.as_ref().map(|runtime| runtime.build),
            ))
            .collect::<Vec<_>>(),
        [
            (
                "qwen3-1-7b-q4-k-m",
                LocalAgentProfile::Compact,
                qwen3,
                true,
                None
            ),
            (
                "llama-3-2-3b-instruct-q4-k-m",
                LocalAgentProfile::Full,
                None,
                false,
                None
            ),
            (
                "qwen3-4b-q4-k-m",
                LocalAgentProfile::Compact,
                qwen3,
                true,
                None
            ),
            (
                "qwen2-5-coder-7b-instruct-q4-k-m",
                LocalAgentProfile::Full,
                None,
                false,
                None
            ),
            (
                "hermes-3-llama-3-1-8b-q4-k-m",
                LocalAgentProfile::Full,
                None,
                false,
                None
            ),
            (
                "qwen3-8b-q4-k-m",
                LocalAgentProfile::Full,
                qwen3,
                true,
                None
            ),
            (
                "qwen2-5-coder-14b-instruct-q4-k-m",
                LocalAgentProfile::Full,
                None,
                false,
                None
            ),
            (
                "qwen3-14b-q4-k-m",
                LocalAgentProfile::Full,
                qwen3,
                true,
                None
            ),
            (
                "devstral-small-2507-q4-k-m",
                LocalAgentProfile::Full,
                None,
                false,
                None
            ),
            (
                "gemma-4-e4b-it-q4-0",
                LocalAgentProfile::Full,
                None,
                false,
                new
            ),
            (
                "gpt-oss-20b-mxfp4",
                LocalAgentProfile::Full,
                None,
                false,
                new
            ),
            (
                "qwen3-6-35b-a3b-q4-k-m",
                LocalAgentProfile::Full,
                None,
                true,
                new
            ),
            (
                "qwen4-35b-a3b-q2-k",
                LocalAgentProfile::Full,
                None,
                true,
                new
            ),
            (
                "qwen4-35b-a3b-q4-k-m",
                LocalAgentProfile::Full,
                None,
                true,
                new
            ),
        ]
    );
    assert!(catalogue.models().iter().all(|model| {
        model.context_tokens == 32_768
            && model.memory.minimum_bytes > model.size_bytes
            && model.memory.recommended_bytes > model.memory.minimum_bytes
            && model.info.is_some()
    }));
    assert_eq!(
        catalogue
            .model("qwen4-35b-a3b-q4-k-m")
            .unwrap()
            .curated()
            .unwrap()
            .len(),
        3
    );
    assert!(
        catalogue
            .model(gent_protocol::DEFAULT_LOCAL_MODEL_ID)
            .is_some()
    );
}

#[test]
fn rejects_unknown_fields_and_unsafe_downloads() {
    let mut unknown = record("model", "a.gguf");
    unknown["extra"] = json!(true);
    assert_eq!(parse(vec![unknown]), Err(LocalModelCatalogError::Malformed));
    let mut unsafe_url = record("model", "a.gguf");
    unsafe_url["files"][0]["huggingface_url"] = json!("http://example.test/a.gguf");
    assert_eq!(
        parse(vec![unsafe_url]),
        Err(LocalModelCatalogError::InvalidRecord("model".into()))
    );
}

#[test]
fn rejects_duplicate_ids_unsafe_filenames_and_repeated_shards() {
    assert_eq!(
        parse(vec![record("model", "a.gguf"), record("model", "b.gguf")]),
        Err(LocalModelCatalogError::Duplicate("model".into()))
    );
    assert_eq!(
        parse(vec![record("model-two", "../b.gguf")]),
        Err(LocalModelCatalogError::InvalidRecord("model-two".into()))
    );
    let mut repeated = record("split", "a-00001-of-00002.gguf");
    let shard = repeated["files"][0].clone();
    repeated["files"] = json!([shard.clone(), shard]);
    assert_eq!(
        parse(vec![repeated]),
        Err(LocalModelCatalogError::InvalidRecord("split".into()))
    );
}

#[test]
fn split_models_total_every_shard_and_launch_from_the_first() {
    let mut split = record("split", "m-00001-of-00002.gguf");
    let mut second = split["files"][0].clone();
    second["local_filename"] = json!("m-00002-of-00002.gguf");
    second["huggingface_url"] = json!(
        "https://huggingface.co/a/b/resolve/0123456789abcdef0123456789abcdef01234567/m-00002-of-00002.gguf"
    );
    second["size_bytes"] = json!(4);
    split["files"].as_array_mut().unwrap().push(second);
    let catalog = parse(vec![split]).unwrap();
    let model = catalog.model("split").unwrap();
    assert_eq!((model.size_bytes, model.primary_file_bytes()), (5, 1));
}

#[test]
fn templates_are_resolved_by_name_and_checked_against_their_hash() {
    let contents = include_str!("../templates/qwen3-tool-use.jinja");
    let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(contents.as_bytes()));
    let mut templated = record("templated", "a.gguf");
    templated["chat_template"] = json!({"file": "qwen3-tool-use.jinja", "sha256": sha});
    let catalog = parse(vec![templated.clone()]).unwrap();
    assert_eq!(
        catalog
            .model("templated")
            .unwrap()
            .chat_template
            .as_ref()
            .unwrap()
            .contents,
        contents
    );
    assert_eq!(
        LocalModelCatalog::from_value(json!({
            "models": [templated.clone()],
            "templates": {"qwen3-tool-use.jinja": "{{ changed }}"}
        })),
        Err(LocalModelCatalogError::TemplateMismatch("templated".into()))
    );
    let mut unknown = templated;
    unknown["chat_template"]["file"] = json!("absent.jinja");
    assert_eq!(
        parse(vec![unknown]),
        Err(LocalModelCatalogError::TemplateMismatch("templated".into()))
    );
}

#[test]
fn memory_requirements_must_cover_the_weights_and_info_stays_short() {
    let mut light = record("light", "a.gguf");
    light["min_memory_bytes"] = json!(1);
    assert_eq!(
        parse(vec![light]),
        Err(LocalModelCatalogError::InvalidRecord("light".into()))
    );
    let mut verbose = record("verbose", "a.gguf");
    verbose["info"] = json!("x".repeat(241));
    assert_eq!(
        parse(vec![verbose]),
        Err(LocalModelCatalogError::InvalidRecord("verbose".into()))
    );
}
