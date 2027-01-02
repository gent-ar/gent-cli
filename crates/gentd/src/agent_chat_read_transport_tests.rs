use gent_protocol::{
    AGENT_CHAT_CONVERSATIONS_CAPABILITY, AGENT_CHAT_TRANSCRIPT_CAPABILITY,
    AgentChatConversationFrame, AgentChatTranscriptFrame, CONVERSATION_BACKGROUND_WORK_CAPABILITY,
    WireFrame, read_frame, read_json_frame,
};
use gent_runtime::catalog::RuntimeCapabilityProfile;
use gent_types::{
    AgentChatConversationSummary, CapabilitySet, DoctorReport, EventPage, HostStatus, Receipt,
};
use serde_json::json;
use tokio::io::duplex;

use super::dispatch;
use crate::{api::RuntimeApi, transport::observed_capabilities};

#[derive(Clone, Default)]
struct Observer(Option<AgentChatConversationSummary>);
impl RuntimeApi for Observer {
    fn capabilities(&self) -> Result<CapabilitySet, String> {
        Ok(CapabilitySet::default())
    }
    fn status(&self) -> Result<HostStatus, String> {
        Err("unused".into())
    }
    fn submit(&self, _: gent_types::Command) -> Result<Receipt, String> {
        Err("unused".into())
    }
    fn read_event_page(&self, _: u64, _: usize) -> Result<EventPage, String> {
        Err("unused".into())
    }
    fn doctor(&self) -> DoctorReport {
        DoctorReport::empty()
    }
    fn dependency_plan(
        &self,
        _: gent_protocol::DependencyPlanRequest,
    ) -> gent_protocol::DependencyPlan {
        unreachable!()
    }
    fn dependency_action(
        &self,
        _: gent_protocol::DependencyActionRequest,
    ) -> Result<gent_protocol::DependencyActionResult, String> {
        Err("unused".into())
    }
    fn submit_decision(
        &self,
        _: gent_types::DecisionCommand,
    ) -> Result<gent_protocol::DecisionSubmission, String> {
        Err("unused".into())
    }
    fn apply_decision_recovery(
        &self,
        _: String,
        _: gent_protocol::DecisionRecoveryEvidence,
    ) -> Result<gent_types::DecisionSettlement, String> {
        Err("unused".into())
    }
    fn start_public_run(
        &self,
        _: gent_protocol::PublicRunStartRequest,
    ) -> Result<gent_protocol::PublicRunResponse, String> {
        Err("unused".into())
    }
    fn resume_public_run(
        &self,
        _: gent_protocol::PublicRunResumeRequest,
    ) -> Result<gent_protocol::PublicRunResponse, String> {
        Err("unused".into())
    }
    fn interrupt_public_run(
        &self,
        _: gent_protocol::PublicRunInterruptRequest,
    ) -> Result<gent_protocol::PublicRunResponse, String> {
        Err("unused".into())
    }
    fn agent_chat_conversation(
        &self,
        _: AgentChatConversationFrame,
    ) -> Result<AgentChatConversationFrame, crate::agent_chat_intent_error::AgentChatIntentError>
    {
        Ok(AgentChatConversationFrame::Summary(
            self.0.clone().expect("a summary is served"),
        ))
    }
    fn conversation_status(&self, _: &str) -> Result<gent_types::ConversationStatus, String> {
        Err("unused".into())
    }
    fn conversation_timeline(&self, _: &str) -> Result<gent_types::ConversationTimeline, String> {
        Err("unused".into())
    }
}

#[tokio::test]
async fn observer_does_not_advertise_or_dispatch_agent_chat_reads() {
    let advertised = observed_capabilities(&RuntimeCapabilityProfile::default());
    assert!(
        !advertised
            .0
            .iter()
            .any(|value| value == AGENT_CHAT_CONVERSATIONS_CAPABILITY)
    );
    assert!(
        !advertised
            .0
            .iter()
            .any(|value| value == AGENT_CHAT_TRANSCRIPT_CAPABILITY)
    );
    let (_, mut writer) = duplex(1024);
    assert!(!dispatch(&mut writer, &Observer::default(), &CapabilitySet::default(), &json!({
        "type": "pageRequest", "body": { "conversationId": "c", "afterCursor": null, "limit": 1 }
    })).await.unwrap());
}

#[tokio::test]
async fn observer_read_is_an_explicit_error_when_a_future_capability_is_injected() {
    let (mut reader, mut writer) = duplex(1024);
    let capabilities = CapabilitySet(vec![AGENT_CHAT_TRANSCRIPT_CAPABILITY.into()]);
    assert!(dispatch(&mut writer, &Observer::default(), &capabilities, &json!({
        "type": "pageRequest", "body": { "conversationId": "c", "afterCursor": null, "limit": 1 }
    })).await.unwrap());
    assert!(
        matches!(read_frame(&mut reader).await.unwrap(), WireFrame::Error { code, .. } if code == "agentChatReadUnavailable")
    );
}

#[test]
fn request_models_stay_parseable_only_when_their_capability_is_negotiated() {
    assert!(
        serde_json::from_value::<AgentChatConversationFrame>(
            json!({ "type": "summaryRequest", "body": { "conversationId": "c" } })
        )
        .is_ok()
    );
    assert!(serde_json::from_value::<AgentChatTranscriptFrame>(json!({ "type": "pageRequest", "body": { "conversationId": "c", "afterCursor": null, "limit": 1 } })).is_ok());
}

fn released_summary(goal_status: &str) -> serde_json::Value {
    json!({
        "conversationId": "c", "title": "Plan", "recap": null, "workspaceId": null,
        "workspacePath": null, "mcpServerCount": 0, "mcpServerNames": [], "updatedAtUnixMs": 1,
        "selection": {"provider": "claude", "model": "haiku", "effort": "low", "mode": "agent"},
        "containment": "unsandboxed", "liveTurn": null,
        "state": {"unread": false, "resumeAtReset": false},
        "goal": {"status": goal_status}
    })
}

async fn served(
    summary: &AgentChatConversationSummary,
    capabilities: &[&str],
) -> serde_json::Value {
    let (mut reader, mut writer) = duplex(8192);
    let capabilities = CapabilitySet(capabilities.iter().map(|item| (*item).into()).collect());
    let request = json!({ "type": "summaryRequest", "body": { "conversationId": "c" } });
    let runtime = Observer(Some(summary.clone()));
    assert!(
        dispatch(&mut writer, &runtime, &capabilities, &request)
            .await
            .unwrap()
    );
    read_json_frame::<_, serde_json::Value>(&mut reader)
        .await
        .unwrap()["body"]
        .take()
}

#[tokio::test]
async fn a_client_of_the_released_version_is_sent_only_what_it_can_read() {
    let released: AgentChatConversationSummary =
        serde_json::from_value(released_summary("paused")).unwrap();
    let mut current = released_summary("setAside");
    current["goal"]["waitsForCommand"] = true.into();
    current["carriedTo"] = json!({ "conversationId": "d", "moved": true });
    current["carriedFrom"] = json!({ "conversationId": "b" });
    current["asksUser"] = true.into();
    current["lastTurnCause"] = "storageFull".into();
    current["lastTurnEnded"] = "failed".into();
    current["backgroundWork"] = json!({ "commands": 1 });
    let current: AgentChatConversationSummary = serde_json::from_value(current).unwrap();
    assert_eq!(
        served(&current, &[AGENT_CHAT_CONVERSATIONS_CAPABILITY]).await,
        serde_json::to_value(&released).unwrap()
    );
    assert_eq!(
        served(
            &current,
            &[
                AGENT_CHAT_CONVERSATIONS_CAPABILITY,
                CONVERSATION_BACKGROUND_WORK_CAPABILITY,
            ],
        )
        .await,
        serde_json::to_value(&current).unwrap()
    );
}
