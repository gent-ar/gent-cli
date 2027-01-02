use std::sync::{Arc, Mutex};

use gent_ports::{AgentChatProjectionLedger, AgentChatPromptDispatchLedger, AgentChatPromptLedger};
use gent_protocol::{AgentChatIntentFrame, conversation_links::LinkedConversationCreate};
use gent_runtime::{
    AgentChatReadService,
    catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile},
};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId, AgentChatSelection,
    HostEpoch, ReceiptId,
};

use super::*;
use crate::{
    CompatibilityAssessment,
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    ordinary_lifecycle_cadence::{AsyncOrdinaryLifecycleHost, pair_with_standalone_readiness},
    ordinary_lifecycle_router::OrdinaryPublicLifecycleRouter,
};

#[path = "runtime_facade_carry_over_tests.rs"]
mod carry_over_tests;
#[path = "runtime_facade_interrupt_ended_tests.rs"]
mod interrupt_ended_tests;
#[path = "runtime_facade_interrupt_idle_tests.rs"]
mod interrupt_idle_tests;
#[path = "runtime_facade_linked_mcp_tests.rs"]
mod linked_mcp_tests;
#[path = "runtime_facade_conversation_names_tests.rs"]
mod names_tests;
#[path = "runtime_facade_projection_window_tests.rs"]
mod projection_window_tests;
#[path = "runtime_facade_provider_accounts_tests.rs"]
mod provider_accounts_tests;
#[path = "runtime_facade_conversation_links_refusal_tests.rs"]
mod refusal_tests;
#[path = "runtime_facade_restore_admission_tests.rs"]
mod restore_admission_tests;
#[path = "runtime_facade_side_question_answer_tests.rs"]
mod side_question_answer_tests;
#[path = "runtime_facade_side_question_busy_tests.rs"]
mod side_question_busy_tests;
#[path = "runtime_facade_side_question_settled_tests.rs"]
mod side_question_settled_tests;
#[path = "runtime_facade_switch_wake_tests.rs"]
mod switch_wake_tests;
#[path = "runtime_facade_conversation_links_tests.rs"]
mod tests;

#[derive(Debug)]
struct Claurst;

#[async_trait::async_trait]
impl AsyncOrdinaryLifecycleHost for Claurst {
    async fn activate_recovery(&mut self) -> Result<(), String> {
        Ok(())
    }
    async fn drive_once(&mut self) -> Result<bool, crate::ordinary_lifecycle_host::DriveFailure> {
        Ok(false)
    }
    async fn begin_shutdown_after_recovery(&mut self) -> Result<(), String> {
        Ok(())
    }
    async fn interrupt_claurst_run(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn shutdown_complete(&self) -> bool {
        true
    }
}

fn selection() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Claurst,
        model: "qwen3-1-7b-q4-k-m".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

pub(super) async fn facade(directory: &std::path::Path) -> RuntimeFacade {
    facade_with_hosts(directory, vec![]).await
}

pub(super) async fn facade_with_hosts(
    directory: &std::path::Path,
    hosts: Vec<Box<dyn crate::ordinary_lifecycle_router::OrdinaryLifecycleHost>>,
) -> RuntimeFacade {
    facade_with(directory, hosts, None).await
}

pub(super) async fn facade_with(
    directory: &std::path::Path,
    hosts: Vec<Box<dyn crate::ordinary_lifecycle_router::OrdinaryLifecycleHost>>,
    side_questions: Option<
        crate::agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
    >,
) -> RuntimeFacade {
    let profile = RuntimeCapabilityProfile::new([
        RuntimeCapabilityFeature::AgentChat,
        RuntimeCapabilityFeature::AgentChatProjection,
        RuntimeCapabilityFeature::TurnFollow,
        RuntimeCapabilityFeature::LocalModels,
    ]);
    let state =
        DaemonCompositionState::open(directory, &profile, CompatibilityAssessment::default())
            .unwrap();
    let router = Arc::new(Mutex::new(
        OrdinaryPublicLifecycleRouter::new(
            AgentChatReadService::new(state.ledger().clone()),
            hosts,
        )
        .unwrap(),
    ));
    let (control, ingress, cadence) =
        pair_with_standalone_readiness(router, state.ledger().clone(), HostEpoch(1));
    ingress
        .attach_async_claurst(Box::new(Claurst))
        .await
        .unwrap();
    let runtime = RuntimeFacade::from_state_with_standalone_authority(
        state,
        None,
        ingress,
        crate::local_model_jobs::tests::models(directory),
        None,
        None,
        None,
        Vec::new(),
        side_questions,
    )
    .unwrap();
    tokio::spawn(cadence.run());
    while control.phase() != crate::ordinary_lifecycle_control::OrdinaryLifecyclePhase::Ready {
        tokio::task::yield_now().await;
    }
    runtime
}

pub(super) fn root(
    runtime: &RuntimeFacade,
    key: &str,
    workspace: impl AsRef<std::path::Path>,
) -> AgentChatConversationId {
    root_with_selection(runtime, key, workspace, selection())
}

pub(super) fn root_with_selection(
    runtime: &RuntimeFacade,
    key: &str,
    workspace: impl AsRef<std::path::Path>,
    selection: AgentChatSelection,
) -> AgentChatConversationId {
    let created = runtime
        .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
            account_id: None,
            temporary: false,
            request_id: AgentChatRequestId(format!("create-{key}")),
            receipt_id: ReceiptId(format!("create-receipt-{key}")),
            workspace_path: workspace.as_ref().display().to_string(),
            selection: Some(selection),
        })
        .unwrap();
    match created.into_iter().next() {
        Some(AgentChatIntentFrame::Created {
            conversation_id, ..
        }) => conversation_id,
        _ => panic!("a root conversation must be created"),
    }
}

fn create_linked(
    runtime: &RuntimeFacade,
    key: &str,
    parent: &AgentChatConversationId,
    label: &str,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    runtime.agent_chat_intent(AgentChatIntentFrame::CreateLinkedConversation(
        LinkedConversationCreate {
            origin_tool_use_id: Some(format!("tool-{key}")),
            ..LinkedConversationCreate::new(
                AgentChatRequestId(format!("linked-{key}")),
                ReceiptId(format!("linked-receipt-{key}")),
                parent.clone(),
                label.into(),
            )
        },
    ))
}

pub(super) fn child(
    runtime: &RuntimeFacade,
    key: &str,
    parent: &AgentChatConversationId,
    label: &str,
) -> AgentChatConversationId {
    match create_linked(runtime, key, parent, label)
        .unwrap()
        .into_iter()
        .next()
    {
        Some(AgentChatIntentFrame::LinkedConversationCreated {
            conversation_id, ..
        }) => conversation_id,
        _ => panic!("a linked conversation must be created"),
    }
}

pub(super) fn title(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> Option<String> {
    runtime
        .agent_chat_reads
        .as_ref()
        .unwrap()
        .detail(&conversation.0)
        .unwrap()
        .summary
        .title
}

pub(super) fn facts(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> Vec<serde_json::Value> {
    runtime
        .conversation_links()
        .unwrap()
        .agent_chat_projection_page(conversation, 0, 64)
        .unwrap()
        .events
        .into_iter()
        .map(|event| event.payload)
        .filter(|payload: &serde_json::Value| payload.get("activity").is_some())
        .map(|payload| payload["activity"].clone())
        .collect()
}

pub(super) fn running(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
    key: &str,
) -> String {
    running_on(runtime, conversation, key, AgentChatProvider::Claurst)
}

pub(super) fn running_on(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
    key: &str,
    provider: AgentChatProvider,
) -> String {
    let ledger = runtime.conversation_links().unwrap().clone();
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(format!("run-{key}")),
            receipt_id: ReceiptId(format!("run-receipt-{key}")),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: "work".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    crate::readiness_test_support::release(&ledger, &saved);
    ledger
        .claim_agent_chat_prompt_dispatch("daemon", HostEpoch(1), provider)
        .unwrap()
        .unwrap();
    let id = &saved.message.message_id;
    ledger
        .begin_agent_chat_prompt_launch(id, "daemon", HostEpoch(1))
        .unwrap();
    ledger
        .confirm_agent_chat_prompt_started(id, "daemon", HostEpoch(1))
        .unwrap();
    id.clone()
}
