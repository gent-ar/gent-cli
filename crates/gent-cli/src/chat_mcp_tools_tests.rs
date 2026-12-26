use super::{call, provider, providers, tools};
use gent_protocol::model_catalog::{
    CatalogModel, ModelCatalog, ModelCatalogSelection, ModelListing, ProviderAvailability,
    ProviderModelCatalog,
};
use gent_types::AgentChatProvider;
use serde_json::json;

#[test]
fn every_chat_tool_explains_that_a_created_chat_is_a_real_conversation() {
    let names = tools()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "gent_chat_create",
            "gent_chat_run",
            "gent_chat_send",
            "gent_chat_wait",
            "gent_chat_list",
            "gent_chat_history"
        ]
    );
    let create = tools()[0]["description"].as_str().unwrap().to_owned();
    assert!(create.contains("real conversation the user can open"));
    assert!(create.contains("not a sub-agent"));
    let send = tools()[2]["description"].as_str().unwrap().to_owned();
    assert!(send.contains("only way to talk to it"));
    let wait = tools()[3]["description"].as_str().unwrap().to_owned();
    assert!(wait.contains("Block until"));
    assert!(wait.contains("does not return while they are still working"));
}

#[test]
fn no_chat_tool_requires_the_caller_to_name_its_own_conversation() {
    for tool in tools() {
        let required = tool["inputSchema"]["required"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !required.iter().any(|value| value == "conversationId"),
            "{} must not require conversationId",
            tool["name"]
        );
    }
}

#[tokio::test]
async fn a_tool_call_without_a_bound_conversation_is_refused_before_any_ipc() {
    let error = call(None, true, None, "gent_chat_list", &json!({}))
        .await
        .expect_err("an unbound chat server cannot act");
    assert!(error.to_string().contains("pass conversationId"));
}

#[tokio::test]
async fn a_wait_rejects_conversation_identifiers_that_are_not_strings() {
    let error = call(
        None,
        true,
        Some("conversation-1"),
        "gent_chat_wait",
        &json!({ "conversationIds": [7] }),
    )
    .await
    .expect_err("only string identifiers are valid");
    assert!(error.to_string().contains("only strings"));
}

#[tokio::test]
async fn an_unknown_provider_is_refused_with_its_code_and_the_valid_providers_before_any_ipc() {
    let error = call(
        None,
        true,
        Some("conversation-1"),
        "gent_chat_create",
        &json!({ "label": "port", "provider": "gemini" }),
    )
    .await
    .expect_err("gemini is not a Gent provider");
    let text = error.to_string();
    assert!(text.ends_with("[selectionProviderUnknown]"), "{text}");
    assert!(text.contains("claude, codex, claurst"), "{text}");
}

#[test]
fn a_provider_name_is_read_without_regard_to_case() {
    assert_eq!(
        provider(&json!({ "provider": " Codex " })).unwrap(),
        Some(gent_types::AgentChatProvider::Codex)
    );
    assert_eq!(provider(&json!({})).unwrap(), None);
}

#[test]
fn the_chat_list_names_every_provider_its_readiness_and_its_models() {
    let model = |id: &str, is_default| CatalogModel {
        id: id.into(),
        label: id.into(),
        description: None,
        is_default,
        efforts: Vec::new(),
        default_effort: None,
        local: None,
        ..CatalogModel::default()
    };
    let catalog = ModelCatalog {
        default_selection: ModelCatalogSelection {
            provider: AgentChatProvider::Claude,
            model: "default".into(),
        },
        providers: vec![
            ProviderModelCatalog {
                provider: AgentChatProvider::Claude,
                label: "Claude".into(),
                availability: ProviderAvailability::Ready,
                listing: ModelListing::Ready,
                models: vec![model("default", true), model("haiku", false)],
                subagents: None,
            },
            ProviderModelCatalog {
                provider: AgentChatProvider::Codex,
                label: "Codex".into(),
                availability: ProviderAvailability::SignedOut,
                listing: ModelListing::Loading,
                models: Vec::new(),
                subagents: None,
            },
        ],
    };
    assert_eq!(
        providers(Some(&catalog)),
        json!([
            {"provider": "claude", "availability": "ready", "defaultModel": "default", "models": ["default", "haiku"]},
            {"provider": "codex", "availability": "signedOut", "defaultModel": null, "models": []}
        ])
    );
    assert_eq!(providers(None), json!([]));
}

#[test]
fn the_client_negotiates_the_capability_every_chat_tool_needs() {
    let declared = crate::local_ipc::client_capabilities();
    assert!(
        declared.0.iter().any(|capability| capability
            == gent_protocol::conversation_links::CONVERSATION_LINKS_CAPABILITY),
        "gentd negotiates the intersection of both capability sets, so a chat tool whose capability the client never \
         declares fails with `conversation links are unavailable from this gentd` against a daemon that supports it"
    );
}

#[tokio::test]
async fn running_sub_agents_needs_one_to_four_tasks_with_a_prompt_each() {
    let task = json!({"label": "port", "prompt": "do it"});
    for tasks in [
        json!([]),
        json!([task, task, task, task, task]),
        json!([{"label": "port"}]),
    ] {
        let arguments = json!({ "tasks": tasks });
        let refused = call(
            None,
            true,
            Some("conversation-1"),
            "gent_chat_run",
            &arguments,
        )
        .await;
        assert!(refused.is_err());
    }
}

#[test]
fn mode_and_isolation_accept_only_the_offered_words_and_default_to_the_safe_ones() {
    use super::{Delegation, choice, run_tasks};
    use gent_types::conversation_delegation::LinkedConversationIsolation::{Shared, Worktree};
    let tasks = |isolation: serde_json::Value| {
        run_tasks(&json!({"tasks": [{"label": "a", "prompt": "b", "isolation": isolation}]}))
    };
    assert_eq!(tasks(json!(null)).unwrap()[0].isolation, Shared);
    assert_eq!(tasks(json!("worktree")).unwrap()[0].isolation, Worktree);
    assert!(tasks(json!("container")).is_err());
    let mode = |value| choice::<Delegation>(&json!({"mode": value}), "mode", &["async"]);
    assert_eq!(mode("async").unwrap(), Some(Delegation::Async));
    let refused = mode("wait").unwrap_err().to_string();
    assert_eq!(refused, "mode must be one of: async");
    assert_eq!(
        choice::<Delegation>(&json!({}), "mode", &["async"]).unwrap(),
        None
    );
}
