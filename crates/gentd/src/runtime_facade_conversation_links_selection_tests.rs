use std::sync::{Arc, Mutex};

use gent_ports::ConversationLinkLedger;
use gent_protocol::{
    AgentChatIntentFrame,
    conversation_links::LinkedConversationCreate,
    model_catalog::{
        CatalogModel, ModelCatalog, ModelCatalogFrame, ModelCatalogSelection, ModelListing,
        ProviderAvailability, ProviderModelCatalog, ProviderSubagents, SubagentDefaultReach,
    },
};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatRequestId,
    AgentChatSelection, ReceiptId, SubagentModel,
};

use super::chosen;
use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    runtime_facade::{
        ModelCatalogPort,
        conversation_links_test_support::{facade, facts, root_with_selection},
        model_catalog::transport::ModelCatalogRejection,
    },
};

fn model(id: &str, is_default: bool) -> CatalogModel {
    CatalogModel {
        id: id.into(),
        label: id.into(),
        description: None,
        is_default,
        efforts: vec![AgentChatEffort::Low, AgentChatEffort::High],
        default_effort: Some(AgentChatEffort::Low),
        local: None,
        ..CatalogModel::default()
    }
}

fn entry(
    provider: AgentChatProvider,
    availability: ProviderAvailability,
    models: Vec<CatalogModel>,
) -> ProviderModelCatalog {
    ProviderModelCatalog {
        provider,
        label: format!("{provider:?}"),
        availability,
        listing: ModelListing::Ready,
        models,
        subagents: None,
    }
}

fn catalog(codex: ProviderAvailability) -> ModelCatalog {
    ModelCatalog {
        default_selection: ModelCatalogSelection {
            provider: AgentChatProvider::Claude,
            model: "default".into(),
        },
        providers: vec![
            entry(
                AgentChatProvider::Claude,
                ProviderAvailability::Ready,
                vec![
                    model("default", true),
                    model("opus", false),
                    model("haiku", false),
                ],
            ),
            entry(
                AgentChatProvider::Codex,
                codex,
                vec![model("gpt-5.6-luna", false), model("gpt-5.6", true)],
            ),
        ],
    }
}

fn claude(model: &str) -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Claude,
        model: model.into(),
        effort: AgentChatEffort::High,
        mode: AgentChatMode::Plan,
    }
}

#[test]
fn a_claude_conversation_opens_a_codex_chat_on_codexs_default_model() {
    let chosen = chosen(
        &catalog(ProviderAvailability::Ready),
        claude("opus"),
        Some(AgentChatProvider::Codex),
        None,
    )
    .unwrap();
    assert_eq!(chosen.provider, AgentChatProvider::Codex);
    assert_eq!(chosen.model, "gpt-5.6");
    assert_eq!(chosen.effort, AgentChatEffort::High);
    assert_eq!(chosen.mode, AgentChatMode::Plan);
}

#[test]
fn a_model_alone_keeps_the_parents_provider() {
    let chosen = chosen(
        &catalog(ProviderAvailability::Ready),
        claude("opus"),
        None,
        Some("haiku".into()),
    )
    .unwrap();
    assert_eq!(chosen, claude("haiku"));
}

#[test]
fn omitting_both_keeps_the_parents_selection_whatever_the_catalog_says() {
    let mut empty = catalog(ProviderAvailability::SignedOut);
    empty.providers.clear();
    assert_eq!(
        chosen(&empty, claude("unlisted"), None, None).unwrap(),
        claude("unlisted")
    );
}

#[test]
fn a_model_the_provider_does_not_offer_is_refused_with_its_offered_models() {
    let refused = chosen(
        &catalog(ProviderAvailability::Ready),
        claude("opus"),
        Some(AgentChatProvider::Codex),
        Some("gpt-4".into()),
    )
    .unwrap_err();
    assert_eq!(refused.code, "selectionModelUnavailable");
    assert!(
        refused.message.contains("gpt-5.6-luna, gpt-5.6"),
        "{}",
        refused.message
    );
}

#[test]
fn a_signed_out_or_absent_provider_is_refused_with_the_ready_providers() {
    for (codex, provider) in [
        (ProviderAvailability::SignedOut, AgentChatProvider::Codex),
        (ProviderAvailability::NotInstalled, AgentChatProvider::Codex),
        (ProviderAvailability::Ready, AgentChatProvider::Claurst),
    ] {
        let refused = chosen(&catalog(codex), claude("opus"), Some(provider), None).unwrap_err();
        assert_eq!(refused.code, "selectionProviderUnavailable");
        assert!(
            refused.message.contains("ready providers: claude"),
            "{}",
            refused.message
        );
    }
}

struct Catalog(Mutex<ProviderAvailability>);

impl ModelCatalogPort for Catalog {
    fn exchange(
        &self,
        frame: ModelCatalogFrame,
    ) -> Result<ModelCatalogFrame, ModelCatalogRejection> {
        let ModelCatalogFrame::ReadModelCatalog { request_id, .. } = frame else {
            return Err(String::from("unexpected").into());
        };
        Ok(ModelCatalogFrame::ModelCatalog {
            request_id,
            catalog: catalog(*self.0.lock().unwrap()),
        })
    }
    fn default_selection(&self) -> AgentChatSelection {
        claude("default")
    }
    fn remember(&self, _: &AgentChatSelection) {}
    fn fit(
        &self,
        selection: &AgentChatSelection,
    ) -> Result<AgentChatSelection, AgentChatIntentError> {
        let catalog = catalog(*self.0.lock().unwrap());
        let offered = catalog
            .providers
            .iter()
            .flat_map(|entry| &entry.models)
            .find(|model| model.id == selection.model)
            .map(|model| model.efforts.clone())
            .unwrap_or_default();
        Ok(AgentChatSelection {
            effort: selection.effort.nearest_in(&offered),
            ..selection.clone()
        })
    }
}

fn create(
    runtime: &crate::RuntimeFacade,
    key: &str,
    parent: &AgentChatConversationId,
    provider: Option<AgentChatProvider>,
    model: Option<&str>,
) -> Result<AgentChatConversationId, AgentChatIntentError> {
    match runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateLinkedConversation(
            LinkedConversationCreate {
                provider,
                model: model.map(str::to_owned),
                ..LinkedConversationCreate::new(
                    AgentChatRequestId(format!("linked-{key}")),
                    ReceiptId(format!("linked-receipt-{key}")),
                    parent.clone(),
                    key.into(),
                )
            },
        ))?
        .into_iter()
        .next()
    {
        Some(AgentChatIntentFrame::LinkedConversationCreated {
            conversation_id, ..
        }) => Ok(conversation_id),
        _ => panic!("a linked conversation reply is returned"),
    }
}

#[tokio::test]
async fn gentd_starts_each_linked_chat_on_the_selection_its_creator_chose() {
    let directory = tempfile::tempdir().unwrap();
    let port = Arc::new(Catalog(Mutex::new(ProviderAvailability::Ready)));
    let runtime = facade(directory.path())
        .await
        .with_model_catalog(port.clone());
    let unfitted = AgentChatSelection {
        effort: AgentChatEffort::Max,
        ..claude("preview")
    };
    let top = root_with_selection(&runtime, "top", directory.path(), unfitted.clone());
    let reads = runtime.agent_chat_reads.as_ref().unwrap();
    let selection_of = |conversation: &AgentChatConversationId| {
        reads.detail(&conversation.0).unwrap().summary.selection
    };

    let codex = create(
        &runtime,
        "codex",
        &top,
        Some(AgentChatProvider::Codex),
        None,
    )
    .unwrap();
    let haiku = create(&runtime, "haiku", &top, None, Some("haiku")).unwrap();
    let inherited = create(&runtime, "inherited", &top, None, None).unwrap();

    assert_eq!(selection_of(&codex).provider, AgentChatProvider::Codex);
    assert_eq!(selection_of(&codex).model, "gpt-5.6");
    assert_eq!(selection_of(&codex).effort, AgentChatEffort::High);
    assert_eq!(selection_of(&codex).mode, AgentChatMode::Plan);
    assert_eq!(selection_of(&haiku), claude("haiku"));
    assert_eq!(selection_of(&inherited), unfitted);
    let announced = &facts(&runtime, &top)[0];
    assert_eq!(announced["type"], "conversationCreated");
    assert_eq!(announced["selection"]["provider"], "codex");
    assert_eq!(announced["selection"]["model"], "gpt-5.6");
    assert_eq!(announced["selection"]["effort"], "high");

    *port.0.lock().unwrap() = ProviderAvailability::SignedOut;
    let refused = create(
        &runtime,
        "signed-out",
        &top,
        Some(AgentChatProvider::Codex),
        None,
    )
    .unwrap_err();
    assert_eq!(refused.code, "selectionProviderUnavailable");
    let unknown = create(&runtime, "unknown", &top, None, Some("claude-9")).unwrap_err();
    assert_eq!(unknown.code, "selectionModelUnavailable");
    let children = runtime
        .conversation_links()
        .unwrap()
        .read_conversation_children(&top.0)
        .unwrap();
    assert_eq!(children.len(), 3);
}

#[test]
fn an_unnamed_model_is_the_users_sub_agent_model_of_that_provider() {
    let mut catalog = catalog(ProviderAvailability::Ready);
    let choices = [
        ("haiku", Some(AgentChatEffort::Low)),
        ("gpt-5.6-luna", None),
    ];
    for (entry, (model, effort)) in catalog.providers.iter_mut().zip(choices) {
        entry.subagents = Some(ProviderSubagents {
            reach: SubagentDefaultReach::AllSubagents,
            choice: Some(SubagentModel {
                model: model.into(),
                effort,
            }),
            unavailable: false,
        });
    }
    let start = |catalog: &ModelCatalog, provider, model: Option<&str>| {
        let selection = chosen(catalog, claude("opus"), provider, model.map(str::to_owned));
        let selection = selection.unwrap();
        (selection.model, selection.effort)
    };
    let codex = Some(AgentChatProvider::Codex);
    let same = Some(AgentChatProvider::Claude);
    let low = AgentChatEffort::Low;
    let high = AgentChatEffort::High;
    assert_eq!(start(&catalog, None, None), ("haiku".into(), low));
    assert_eq!(start(&catalog, same, None), ("haiku".into(), low));
    assert_eq!(start(&catalog, codex, None), ("gpt-5.6-luna".into(), low));
    assert_eq!(start(&catalog, None, Some("opus")), ("opus".into(), high));
    assert_eq!(
        start(&catalog, codex, Some("gpt-5.6")),
        ("gpt-5.6".into(), high)
    );
    for entry in &mut catalog.providers {
        entry.subagents.as_mut().unwrap().unavailable = true;
    }
    assert_eq!(start(&catalog, None, None), ("opus".into(), high));
    assert_eq!(start(&catalog, codex, None), ("gpt-5.6".into(), high));
}
