use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gent_ports::{
    AgentChatPromptDispatchLedger, Ledger, NormalizedSessionBatchLedger, RunLease,
    RunLifecycleFactLedger,
};
use gent_runtime::AgentChatReadService;
use gent_types::{
    AgentChatConversationId, AgentChatPromptDisposition, AgentChatProvider, AgentChatRunId,
    ConversationWorkStatus, HostEpoch, NormalizedProviderEvent, NormalizedSessionBatch,
    NormalizedSessionLifecycle, ReceiptId,
};

use super::super::StandaloneReadiness;
use super::install_hold_tests::{held, setup};
use crate::{
    agent_chat_api::{PromptCommitWake, PromptWake},
    ordinary_lifecycle_cadence::{held_recovery::StandaloneHeldRecovery, pair_with_readiness},
    ordinary_lifecycle_router::OrdinaryPublicLifecycleRouter,
};

#[derive(Debug)]
struct Absent;
impl crate::standalone_provider_readiness::StandalonePublicProviderReadiness for Absent {
    fn is_ready(&self, _: gent_types::AgentChatProvider) -> Result<bool, String> {
        Ok(false)
    }
}

#[tokio::test]
async fn startup_closes_work_a_previous_gentd_left_open_before_it_serves_even_with_no_provider_host()
 {
    let (_directory, ledger, old) = setup();
    let stale = held(&ledger, &old, "stale");
    ledger
        .claim_run_lease(&RunLease {
            run_id: stale.run.clone(),
            coordinator_id: "daemon".into(),
            host_epoch: HostEpoch(1),
        })
        .unwrap();
    ledger
        .save_run_session_binding(&gent_ports::RunSessionBinding {
            run_id: stale.run.clone(),
            provider_session_id: "session".into(),
        })
        .unwrap();
    ledger
        .append_normalized_session_batch(&NormalizedSessionBatch {
            coordinator_id: "daemon".into(),
            conversation_id: stale.conversation.clone(),
            run_id: stale.run.clone(),
            turn_id: stale.turn_id.clone(),
            host_epoch: HostEpoch(1),
            lifecycle_event_id: "lifecycle-child".into(),
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::ChildStarted {
                    child_id: "agent".into(),
                    parent_tool_use_id: "spawn".into(),
                },
            },
            transcript: None,
            activity_event_id: None,
            activity: None,
        })
        .unwrap();
    let subagents = |ledger: &gent_store::SqliteLedger| {
        ledger
            .run_live_status(&stale.run)
            .unwrap()
            .unwrap()
            .status
            .subagent_work
    };
    assert_ne!(subagents(&ledger), ConversationWorkStatus::None);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    let epoch = ledger.fence_and_open(HostEpoch(1)).unwrap().epoch;
    let router =
        OrdinaryPublicLifecycleRouter::new(AgentChatReadService::new(ledger.clone()), Vec::new())
            .unwrap();
    let (control, _, cadence) = pair_with_readiness(
        Arc::new(Mutex::new(router)),
        StandaloneReadiness::new_with_public_readiness(
            ledger.clone(),
            epoch,
            None,
            Arc::new(Absent),
        ),
    );
    let task = tokio::spawn(cadence.run());

    tokio::time::timeout(Duration::from_secs(5), control.wait_until_ready())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(subagents(&ledger), ConversationWorkStatus::None);
    task.abort();
}

#[tokio::test]
async fn a_message_whose_admission_met_a_busy_ledger_is_admitted_again_without_a_restart() {
    let (directory, ledger, absent) = setup();
    let message = held(&ledger, &absent, "busy");
    let router =
        OrdinaryPublicLifecycleRouter::new(AgentChatReadService::new(ledger.clone()), Vec::new())
            .unwrap();
    let (_, mut ingress, _) = pair_with_readiness(
        Arc::new(Mutex::new(router)),
        StandaloneReadiness::new_with_public_readiness(
            ledger.clone(),
            HostEpoch(1),
            None,
            Arc::new(crate::standalone_provider_readiness::AllowStandalonePublicProviders),
        ),
    );
    let holder = rusqlite::Connection::open(directory.path().join("gent.db")).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    ingress
        .wake_after_prompt_commit(PromptWake {
            conversation_id: AgentChatConversationId(message.conversation.clone()),
            run_id: AgentChatRunId(message.run.clone()),
            receipt_id: ReceiptId(message.receipt.clone()),
            disposition: AgentChatPromptDisposition::Send,
        })
        .unwrap_err();
    holder.execute_batch("ROLLBACK").unwrap();
    let pending = || {
        ledger
            .has_pending_agent_chat_prompt_dispatch(AgentChatProvider::Codex)
            .unwrap()
    };
    assert!(!pending());

    assert!(ingress.take_storage_retry());
    ingress.recover().await.unwrap();

    assert!(pending());
    assert!(!ingress.take_storage_retry());
}
