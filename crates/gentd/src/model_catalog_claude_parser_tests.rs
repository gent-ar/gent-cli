use gent_types::AgentChatEffort::{High, Low, Max, Medium, XHigh};
use serde_json::json;

use super::claude_model;

#[test]
fn the_provider_default_alias_and_unknown_future_models_preserve_their_real_metadata() {
    let entries = [
        json!({"value": "default", "displayName": "Default (recommended)", "supportedEffortLevels": ["low", "high"]}),
        json!({"value": "provider-future", "displayName": "Future family", "description": "Provider description", "isDefault": false,
            "supportedEffortLevels": ["low", "high"], "defaultEffortLevel": "high"}),
    ];
    let models = entries.iter().filter_map(claude_model).collect::<Vec<_>>();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["default", "provider-future"]
    );
    assert!(models[0].is_default);
    assert_eq!(models[0].label, "Default (recommended)");
    assert_eq!(models[0].default_effort, None);
    assert_eq!(models[1].label, "Future family");
    assert_eq!(
        models[1].description.as_deref(),
        Some("Provider description")
    );
    assert!(!models[1].is_default);
    assert_eq!(models[1].default_effort, Some(High));
}

#[test]
fn missing_or_unsupported_effort_defaults_are_not_invented() {
    for entry in [
        json!({"value": "provider-one", "supportedEffortLevels": ["medium"]}),
        json!({"value": "provider-two", "supportedEffortLevels": ["low"], "defaultEffortLevel": "high"}),
    ] {
        assert_eq!(claude_model(&entry).unwrap().default_effort, None);
    }
}

#[test]
fn captured_managed_and_new_binary_catalogs_keep_every_reported_selector() {
    for capture in [
        include_str!("../fixtures/model_catalog/public-claude-2.1.271.json"),
        include_str!("../fixtures/model_catalog/public-claude-2.1.354.json"),
    ] {
        let fixture: serde_json::Value = serde_json::from_str(capture).unwrap();
        let models = fixture["pages"][0]["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(claude_model)
            .collect::<Vec<_>>();
        let ids = models
            .into_iter()
            .map(|model| serde_json::Value::String(model.id))
            .collect::<Vec<_>>();
        assert_eq!(ids, *fixture["expectedIds"].as_array().unwrap());
    }
}

#[test]
fn a_newly_released_claude_model_is_listed_with_the_options_the_provider_reported() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../fixtures/model_catalog/public-claude-2.1.354.json"
    ))
    .unwrap();
    let models = fixture["pages"][0]["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(claude_model)
        .collect::<Vec<_>>();
    let listed = |id: &str| models.iter().find(|model| model.id == id).unwrap();
    let full = [Low, Medium, High, XHigh, Max];
    for (id, label, efforts) in [
        ("opus", "Opus 5.6", full.as_slice()),
        ("sonnet", "Sonnet 5.6", full.as_slice()),
        ("claude-opus-4-6", "Opus 4.6", &[Low, Medium, High, Max]),
        ("claude-haiku-4-5-20251001", "Haiku 4.5", &[]),
    ] {
        assert_eq!(listed(id).label, label);
        assert_eq!(listed(id).efforts, efforts, "{id}");
    }
}

#[test]
fn an_effort_level_gent_does_not_know_is_left_out_without_losing_the_model() {
    let model = claude_model(&json!({"value": "provider-future",
        "supportedEffortLevels": ["high", "provider-future-effort"],
        "defaultEffortLevel": "provider-future-effort"}))
    .unwrap();
    assert_eq!(model.id, "provider-future");
    assert_eq!(model.label, "provider-future");
    assert_eq!(model.efforts, [High]);
    assert_eq!(model.default_effort, None);
}

#[test]
fn older_claude_versions_are_marked_as_overflow_only_when_the_provider_says_so() {
    let model = |entry| serde_json::to_value(claude_model(&entry).unwrap()).unwrap();
    let older = model(json!({"value": "claude-opus-5", "displayName": "Opus 5", "overflow": true}));
    assert_eq!(older["overflow"], true);
    let current = model(json!({"value": "opus", "displayName": "Opus 5.6"}));
    assert_eq!(current.get("overflow"), None);
}
