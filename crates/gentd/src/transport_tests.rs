use gent_protocol::{
    AGENT_CHAT_TURN_FOLLOW_CAPABILITY, CONVERSATION_STATUS_CAPABILITY, ConversationStatusFrame,
    DecisionRecoveryEvidence, DependencyAction, DependencyActionRequest, DependencyActionState,
    DependencyPlan, DependencyPlanRequest, DependencyProvider, Hello, PublicRunOutcome,
    PublicRunResponse, PublicRunStartRequest, WORKSPACE_GIT_CAPABILITY, WireFrame,
    WorkspaceGitFrame, read_frame, read_json_frame, write_frame, write_json_frame,
};
use gent_runtime::{TurnFollowRead, TurnFollowRequest};
use gent_types::{
    CapabilitySet, DecisionCommand, DecisionSettlement, DecisionSettlementPhase, DoctorReport,
    HostEpoch, HostStatus, PROTOCOL_MAX, PROTOCOL_MIN, Receipt, ReceiptId, ReceiptStatus,
};
use tokio::io::duplex;

use crate::api::RuntimeApi;
use crate::transport::serve_connection;

#[derive(Clone, Debug)]
pub(crate) struct FakeRuntime;

impl RuntimeApi for FakeRuntime {
    fn capabilities(&self) -> Result<CapabilitySet, String> {
        Ok(CapabilitySet(vec![
            CONVERSATION_STATUS_CAPABILITY.into(),
            gent_protocol::speech_catalog::SPEECH_CATALOG_CAPABILITY.into(),
            AGENT_CHAT_TURN_FOLLOW_CAPABILITY.into(),
            WORKSPACE_GIT_CAPABILITY.into(),
            "events".into(),
        ]))
    }

    fn status(&self) -> Result<HostStatus, String> {
        Ok(HostStatus {
            host_epoch: HostEpoch(1),
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: self.capabilities()?,
            executable_digest_sha256: None,
        })
    }
    fn submit(&self, _: gent_types::Command) -> Result<gent_types::Receipt, String> {
        Err("not used".into())
    }
    fn read_event_page(&self, _: u64, _: usize) -> Result<gent_types::EventPage, String> {
        Ok(gent_types::EventPage {
            events: Vec::new(),
            next_after_cursor: None,
        })
    }
    fn doctor(&self) -> DoctorReport {
        DoctorReport::empty()
    }
    fn dependency_plan(&self, request: DependencyPlanRequest) -> DependencyPlan {
        DependencyPlan::reviewed(
            request.provider,
            request.action,
            "review vendor installer",
            true,
        )
    }
    fn dependency_action(
        &self,
        request: DependencyActionRequest,
    ) -> Result<gent_protocol::DependencyActionResult, String> {
        Ok(gent_protocol::DependencyActionResult {
            plan: self.dependency_plan(DependencyPlanRequest {
                provider: request.provider,
                action: request.action,
            }),
            state: if request.consent_granted {
                DependencyActionState::Completed
            } else {
                DependencyActionState::ConsentRequired
            },
            receipt: Receipt {
                receipt_id: ReceiptId("fake".into()),
                idempotency_key: request.idempotency_key,
                status: ReceiptStatus::Rejected,
                host_epoch: request.host_epoch,
            },
            detail: None,
        })
    }
    fn submit_decision(
        &self,
        command: DecisionCommand,
    ) -> Result<gent_protocol::DecisionSubmission, String> {
        Ok(gent_protocol::DecisionSubmission::Accepted(
            DecisionSettlement {
                decision_id: command.decision_id,
                idempotency_key: command.idempotency_key,
                phase: DecisionSettlementPhase::Pending,
            },
        ))
    }
    fn apply_decision_recovery(
        &self,
        decision_id: String,
        evidence: DecisionRecoveryEvidence,
    ) -> Result<DecisionSettlement, String> {
        let phase = match evidence {
            DecisionRecoveryEvidence::AcknowledgementUnprovable => {
                DecisionSettlementPhase::Unprovable
            }
            DecisionRecoveryEvidence::RecoveryRequired => DecisionSettlementPhase::RecoveryRequired,
        };
        Ok(DecisionSettlement {
            decision_id,
            idempotency_key: "fake".into(),
            phase,
        })
    }
    fn start_public_run(
        &self,
        request: PublicRunStartRequest,
    ) -> Result<PublicRunResponse, String> {
        Ok(PublicRunResponse {
            run_id: request.run_id,
            outcome: PublicRunOutcome::Denied,
        })
    }
    fn resume_public_run(
        &self,
        request: gent_protocol::PublicRunResumeRequest,
    ) -> Result<PublicRunResponse, String> {
        Ok(PublicRunResponse {
            run_id: request.run_id,
            outcome: PublicRunOutcome::Denied,
        })
    }
    fn interrupt_public_run(
        &self,
        request: gent_protocol::PublicRunInterruptRequest,
    ) -> Result<PublicRunResponse, String> {
        Ok(PublicRunResponse {
            run_id: request.run_id,
            outcome: PublicRunOutcome::Denied,
        })
    }
    fn conversation_status(
        &self,
        conversation_id: &str,
    ) -> Result<gent_types::ConversationStatus, String> {
        if conversation_id == SLOW_CONVERSATION {
            std::thread::sleep(SLOW_GIT_STATUS);
        }
        Ok(gent_types::ConversationStatus {
            conversation_id: conversation_id.into(),
            runs: Vec::new(),
        })
    }
    fn conversation_timeline(
        &self,
        conversation_id: &str,
    ) -> Result<gent_types::ConversationTimeline, String> {
        Ok(gent_types::ConversationTimeline {
            conversation_id: conversation_id.into(),
            runs: Vec::new(),
            artifacts: Vec::new(),
        })
    }
    fn agent_chat_turn_follow(&self, _: TurnFollowRequest) -> Result<TurnFollowRead, String> {
        Ok(super::turn_follow_tests::read())
    }
    fn workspace_git(
        &self,
        frame: WorkspaceGitFrame,
        _: crate::text_only_run::Requester,
    ) -> Result<WorkspaceGitFrame, crate::agent_chat_intent_error::AgentChatIntentError> {
        let WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            ..
        } = frame
        else {
            return Err("not used".into());
        };
        std::thread::sleep(SLOW_GIT_STATUS);
        Ok(WorkspaceGitFrame::GitReply {
            request_id,
            directory,
            result: gent_types::WorkspaceGitResult::Status { status: None },
        })
    }
}

pub(crate) const SLOW_GIT_STATUS: std::time::Duration = std::time::Duration::from_secs(3);
pub(crate) const SLOW_CONVERSATION: &str = "slow-conversation";

pub(crate) fn hello() -> WireFrame {
    WireFrame::Hello(Hello {
        protocol_min: PROTOCOL_MIN,
        protocol_max: PROTOCOL_MAX,
        capabilities: CapabilitySet(vec!["events".into()]),
    })
}

fn conversation_hello() -> WireFrame {
    WireFrame::Hello(Hello {
        protocol_min: PROTOCOL_MIN,
        protocol_max: PROTOCOL_MAX,
        capabilities: CapabilitySet(vec![CONVERSATION_STATUS_CAPABILITY.into()]),
    })
}

#[tokio::test]
async fn closing_before_hello_is_a_normal_connection_end() {
    let (client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    drop(client);
    assert!(task.await.unwrap().is_ok());
}

#[cfg(unix)]
#[tokio::test]
async fn unix_peer_close_before_hello_is_a_normal_connection_end() {
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join("gentd.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let client = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    drop(client);
    let result = task.await.unwrap();
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn handshake_is_mandatory_before_requests() {
    let (mut client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut client, &WireFrame::StatusRequest)
        .await
        .unwrap();
    assert!(
        matches!(read_frame(&mut client).await.unwrap(), WireFrame::Error { code, .. } if code == "handshakeRequired")
    );
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn conversation_status_uses_the_negotiated_extension_without_a_receipt() {
    let (mut client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut client, &conversation_hello())
        .await
        .unwrap();
    assert!(matches!(
        read_frame(&mut client).await.unwrap(),
        WireFrame::Negotiated(answer)
            if answer.capabilities.0 == vec![CONVERSATION_STATUS_CAPABILITY]
    ));
    write_json_frame(
        &mut client,
        &ConversationStatusFrame::Request {
            conversation_id: "conversation-1".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        read_json_frame::<_, ConversationStatusFrame>(&mut client)
            .await
            .unwrap(),
        ConversationStatusFrame::Status(status) if status.conversation_id == "conversation-1"
    ));
    drop(client);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn conversation_status_is_rejected_without_its_negotiated_capability() {
    let (mut client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut client, &hello()).await.unwrap();
    let _ = read_frame(&mut client).await.unwrap();
    write_json_frame(
        &mut client,
        &ConversationStatusFrame::Request {
            conversation_id: "conversation-1".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        read_frame(&mut client).await.unwrap(),
        WireFrame::Error { code, .. } if code == "invalidCommand"
    ));
    drop(client);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn typed_dependency_requests_need_consent_and_never_start_an_installer() {
    let (mut client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut client, &hello()).await.unwrap();
    assert!(matches!(
        read_frame(&mut client).await.unwrap(),
        WireFrame::Negotiated(answer) if answer.capabilities == CapabilitySet(vec!["events".into()])
    ));
    write_frame(
        &mut client,
        &WireFrame::DependencyActionRequest(DependencyActionRequest {
            provider: DependencyProvider::Claude,
            action: DependencyAction::Install,
            consent_granted: false,
            receipt_id: ReceiptId("fake".into()),
            idempotency_key: "fake".into(),
            host_epoch: HostEpoch(1),
            reviewed_plan_digest: "fake".into(),
        }),
    )
    .await
    .unwrap();
    assert!(
        matches!(read_frame(&mut client).await.unwrap(), WireFrame::DependencyActionResult(result) if result.state == DependencyActionState::ConsentRequired)
    );
    drop(client);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn onboarding_is_read_only_and_returns_the_closed_provider_model() {
    let (mut client, server) = duplex(1024);
    let task = tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut client, &hello()).await.unwrap();
    let _ = read_frame(&mut client).await.unwrap();
    write_frame(&mut client, &WireFrame::OnboardingRequest)
        .await
        .unwrap();
    assert!(matches!(
        read_frame(&mut client).await.unwrap(),
        WireFrame::Onboarding(state)
            if state.branches.len() == 3
                && state.branches[0].provider == gent_types::OnboardingProvider::Gent
    ));
    drop(client);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_slow_workspace_git_request_leaves_the_runtime_free_for_other_clients() {
    let started = std::time::Instant::now();
    let (mut busy, server) = duplex(4096);
    tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(
        &mut busy,
        &WireFrame::Hello(Hello {
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: CapabilitySet(vec![WORKSPACE_GIT_CAPABILITY.into()]),
        }),
    )
    .await
    .unwrap();
    let _ = read_frame(&mut busy).await.unwrap();
    write_json_frame(
        &mut busy,
        &WorkspaceGitFrame::GitRequest {
            request_id: "request-1".into(),
            directory: "/workspace".into(),
            operation: gent_types::WorkspaceGitOperation::Status,
        },
    )
    .await
    .unwrap();

    let (mut other, server) = duplex(4096);
    tokio::spawn(serve_connection(server, FakeRuntime));
    write_frame(&mut other, &hello()).await.unwrap();

    assert!(matches!(
        read_frame(&mut other).await.unwrap(),
        WireFrame::Negotiated(_)
    ));
    assert!(started.elapsed() < SLOW_GIT_STATUS / 3);
    assert!(matches!(
        read_json_frame::<_, WorkspaceGitFrame>(&mut busy)
            .await
            .unwrap(),
        WorkspaceGitFrame::GitReply { .. }
    ));
}
