use gent_types::{
    CapabilitySet, Command, DecisionCommand, DecisionSettlement, DoctorReport, EventPage,
    HostStatus, OnboardingState, Receipt,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
mod agent_chat;
mod agent_chat_carry_over;
mod agent_chat_checkpoint;
pub mod agent_chat_commands;
mod agent_chat_conversation_config;
mod agent_chat_discard;
mod agent_chat_intent;
pub mod agent_chat_interrupt;
mod agent_chat_permission;
mod agent_chat_projection;
mod agent_chat_provider_warm;
pub mod agent_chat_receipt_lookup;
mod agent_chat_rename;
mod agent_chat_sessions;
mod agent_chat_side_question;
mod agent_chat_steer;
mod agent_chat_user_command;
mod attachments;
mod automations;
mod conversation_activity;
mod conversation_content;
mod conversation_index;
pub mod conversation_links;
mod conversation_state;
mod conversation_status;
mod conversation_timeline;
mod decision;
mod dependencies;
mod event_stream;
mod forge;
mod goal;
mod local_models;
pub mod managed_mcp;
pub mod model_catalog;
mod orchestration;
mod permission_policy;
mod prompt_provider_provision;
mod prompt_templates;
mod provider_accounts;
mod provider_auth;
mod provider_install_review;
mod provider_readiness;
mod reviewed_plan;
mod runs;
pub mod runtime_activation;
mod runtime_maintenance;
pub mod runtime_owner;
mod runtime_update;
pub mod sandbox_unavailable;
pub mod speech_catalog;
mod turn_follow;
mod workspace_documents;
mod workspace_git;
pub mod workspace_unavailable;

mod exports;
pub use exports::*;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub protocol_min: u16,
    pub protocol_max: u16,
    #[serde(default)]
    pub capabilities: CapabilitySet,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Negotiated {
    pub protocol: u16,
    pub capabilities: CapabilitySet,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", content = "body", rename_all = "camelCase")]
pub enum WireFrame {
    Hello(Hello),
    Negotiated(Negotiated),
    Command(Command),
    Receipt(Receipt),
    StatusRequest,
    Status(HostStatus),
    DoctorRequest,
    DoctorReport(DoctorReport),
    OnboardingRequest,
    Onboarding(OnboardingState),
    DependencyPlanRequest(DependencyPlanRequest),
    DependencyPlan(DependencyPlan),
    DependencyActionRequest(DependencyActionRequest),
    DependencyActionResult(DependencyActionResult),
    DecisionSubmit(DecisionCommand),
    DecisionSubmission(DecisionSubmission),
    DecisionEvidence {
        decision_id: String,
        evidence: DecisionEvidence,
    },
    DecisionRecovery {
        decision_id: String,
        evidence: DecisionRecoveryEvidence,
    },
    DecisionSettlement(DecisionSettlement),
    PublicRunStart(PublicRunStartRequest),
    PublicRunResume(PublicRunResumeRequest),
    PublicRunInterrupt(PublicRunInterruptRequest),
    PublicRunResponse(PublicRunResponse),
    Subscribe {
        after_cursor: u64,
    },
    Events {
        page: EventPage,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("unsupported public provider: {0}")]
    UnsupportedProvider(String),
    #[error("unsupported dependency action: {0}")]
    UnsupportedDependencyAction(String),
    #[error(
        "protocol ranges do not overlap: client {client_min}..={client_max}, server {server_min}..={server_max}"
    )]
    IncompatibleVersion {
        client_min: u16,
        client_max: u16,
        server_min: u16,
        server_max: u16,
    },
}

pub fn negotiate(
    hello: &Hello,
    server_min: u16,
    server_max: u16,
    server_capabilities: &CapabilitySet,
) -> Result<Negotiated, ProtocolError> {
    let minimum = hello.protocol_min.max(server_min);
    let maximum = hello.protocol_max.min(server_max);
    if minimum > maximum {
        return Err(ProtocolError::IncompatibleVersion {
            client_min: hello.protocol_min,
            client_max: hello.protocol_max,
            server_min,
            server_max,
        });
    }
    Ok(Negotiated {
        protocol: maximum,
        capabilities: hello.capabilities.intersection(server_capabilities),
    })
}

pub async fn write_frame<W>(writer: &mut W, frame: &WireFrame) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    write_json_frame(writer, frame).await
}

pub async fn write_json_frame<W, T>(writer: &mut W, frame: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut bytes = Vec::new();
    encode_json_frame(&mut bytes, frame)?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

pub fn encode_json_frame<T: Serialize>(bytes: &mut Vec<u8>, frame: &T) -> io::Result<()> {
    let start = bytes.len();
    bytes.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut *bytes, frame).map_err(io::Error::other)?;
    let length =
        u32::try_from(bytes.len() - start - 4).map_err(|_| io::Error::other("frame too large"))?;
    bytes[start..start + 4].copy_from_slice(&length.to_be_bytes());
    Ok(())
}

pub async fn read_frame<R>(reader: &mut R) -> io::Result<WireFrame>
where
    R: AsyncRead + Unpin,
{
    read_json_frame(reader).await
}

pub async fn read_json_frame<R, T>(reader: &mut R) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let length = reader.read_u32().await?;
    let length = usize::try_from(length).map_err(|_| io::Error::other("invalid frame length"))?;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds maximum size",
        ));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}
