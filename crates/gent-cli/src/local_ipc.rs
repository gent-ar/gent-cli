use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use gent_protocol::{
    AGENT_CHAT_CONVERSATIONS_CAPABILITY, AGENT_CHAT_INTENTS_CAPABILITY,
    AGENT_CHAT_PERMISSIONS_CAPABILITY, AGENT_CHAT_SESSIONS_CAPABILITY,
    AGENT_CHAT_SIDE_QUESTION_CAPABILITY, AGENT_CHAT_TRANSCRIPT_CAPABILITY,
    AGENT_CHAT_TURN_FOLLOW_CAPABILITY, ATTACHMENTS_CAPABILITY, AUTOMATIONS_CAPABILITY,
    CONVERSATION_ACTIVITY_CAPABILITY, CONVERSATION_CONTENT_CAPABILITY,
    CONVERSATION_INDEX_CAPABILITY, CONVERSATION_STATUS_CAPABILITY,
    CONVERSATION_TIMELINE_CAPABILITY, EVENT_STREAM_CAPABILITY, FORGE_CONNECTORS_CAPABILITY,
    GOAL_CAPABILITY, Hello, LOCAL_MODELS_CAPABILITY, ORCHESTRATION_CAPABILITY,
    PERMISSION_POLICY_CAPABILITY, PROMPT_PROVIDER_PROVISION_CAPABILITY,
    PROMPT_TEMPLATES_CAPABILITY, PROVIDER_AUTH_CAPABILITY, PROVIDER_READINESS_CAPABILITY,
    REVIEWED_PLAN_CAPABILITY, RUNTIME_MAINTENANCE_CAPABILITY, RUNTIME_UPDATE_CHECK_CAPABILITY,
    WORKSPACE_DOCUMENTS_CAPABILITY, WORKSPACE_GIT_CAPABILITY, WireFrame,
    model_catalog::{MODEL_CATALOG_CAPABILITY, MODEL_CATALOG_SUBAGENTS_CAPABILITY},
    read_frame, write_frame,
};
#[cfg(unix)]
use gent_types::local_socket_path;
#[cfg(windows)]
#[path = "local_ipc_windows.rs"]
mod windows;
use gent_types::{CapabilitySet, PROTOCOL_MAX, PROTOCOL_MIN};
use gent_types::{default_data_dir as resolve_default_data_dir, resolve_sibling_binary};

use crate::cli_error::{CliError, Failure};

const NEGOTIATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

pub(crate) async fn request(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    frame: WireFrame,
) -> Result<WireFrame, Box<dyn std::error::Error>> {
    let (mut stream, _) = connect_and_negotiate(data_dir, no_autostart).await?;
    write_frame(&mut stream, &frame).await?;
    read_reply(&mut stream).await
}

pub(crate) async fn read_reply<S, T>(stream: &mut S) -> Result<T, Box<dyn std::error::Error>>
where
    S: tokio::io::AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let raw: serde_json::Value = gent_protocol::read_json_frame(stream).await?;
    if let Some(error) = CliError::from_reply(&raw) {
        return Err(error.into());
    }
    serde_json::from_value(raw).map_err(|_| "gentd returned a reply gent does not recognize".into())
}

pub(crate) async fn connect_and_negotiate(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
) -> Result<(LocalStream, CapabilitySet), Box<dyn std::error::Error>> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    let mut stream = connect_or_start(&data_dir, no_autostart).await?;
    tokio::time::timeout(NEGOTIATION_TIMEOUT, async {
        write_frame(
            &mut stream,
            &WireFrame::Hello(Hello {
                protocol_min: PROTOCOL_MIN,
                protocol_max: PROTOCOL_MAX,
                capabilities: client_capabilities(),
            }),
        )
        .await?;
        match read_frame(&mut stream).await? {
            WireFrame::Negotiated(answer) => Ok((stream, answer.capabilities)),
            WireFrame::Error { code, message } => Err(CliError::daemon(code, message).into()),
            _ => Err("daemon did not negotiate protocol".into()),
        }
    })
    .await
    .map_err(|_| unavailable("gentd did not negotiate within 3 seconds"))?
}

#[must_use]
pub(crate) fn client_capabilities() -> CapabilitySet {
    let mut capabilities = vec![
        AGENT_CHAT_INTENTS_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_STEER_TURN_CAPABILITY.into(),
        "agent-chat-steer-turn-claude-v1".into(),
        "agent-chat-steer-turn-codex-v1".into(),
        "agent-chat-steer-turn-claurst-v1".into(),
        AGENT_CHAT_PERMISSIONS_CAPABILITY.into(),
        AGENT_CHAT_CONVERSATIONS_CAPABILITY.into(),
        AGENT_CHAT_TRANSCRIPT_CAPABILITY.into(),
        AGENT_CHAT_TURN_FOLLOW_CAPABILITY.into(),
        AGENT_CHAT_SESSIONS_CAPABILITY.into(),
        ATTACHMENTS_CAPABILITY.into(),
        CONVERSATION_ACTIVITY_CAPABILITY.into(),
        CONVERSATION_INDEX_CAPABILITY.into(),
        CONVERSATION_STATUS_CAPABILITY.into(),
        CONVERSATION_TIMELINE_CAPABILITY.into(),
        RUNTIME_MAINTENANCE_CAPABILITY.into(),
        RUNTIME_UPDATE_CHECK_CAPABILITY.into(),
        PERMISSION_POLICY_CAPABILITY.into(),
        PROVIDER_AUTH_CAPABILITY.into(),
        gent_protocol::PROVIDER_AUTH_LOGOUT_CAPABILITY.into(),
        gent_protocol::PROVIDER_ACCOUNTS_CAPABILITY.into(),
        gent_protocol::PROVIDER_DEFAULT_ACCOUNT_CAPABILITY.into(),
        gent_protocol::PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY.into(),
        PROVIDER_READINESS_CAPABILITY.into(),
        PROMPT_PROVIDER_PROVISION_CAPABILITY.into(),
        REVIEWED_PLAN_CAPABILITY.into(),
        "decisions".into(),
        EVENT_STREAM_CAPABILITY.into(),
        GOAL_CAPABILITY.into(),
        ORCHESTRATION_CAPABILITY.into(),
        LOCAL_MODELS_CAPABILITY.into(),
        "events".into(),
        "host-epoch".into(),
        "receipts".into(),
    ];
    capabilities.extend([
        CONVERSATION_CONTENT_CAPABILITY.into(),
        WORKSPACE_GIT_CAPABILITY.into(),
        gent_protocol::WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY.into(),
        MODEL_CATALOG_CAPABILITY.into(),
        MODEL_CATALOG_SUBAGENTS_CAPABILITY.into(),
        PROMPT_TEMPLATES_CAPABILITY.into(),
        WORKSPACE_DOCUMENTS_CAPABILITY.into(),
        FORGE_CONNECTORS_CAPABILITY.into(),
        AUTOMATIONS_CAPABILITY.into(),
        AGENT_CHAT_SIDE_QUESTION_CAPABILITY.into(),
        gent_protocol::conversation_links::CONVERSATION_LINKS_CAPABILITY.into(),
        gent_protocol::agent_chat_commands::AGENT_CHAT_COMMANDS_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_CONVERSATION_CONFIG_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_ARCHIVE_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_RENAME_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_CARRY_OVER_CAPABILITY.into(),
        gent_protocol::CONVERSATION_BACKGROUND_WORK_CAPABILITY.into(),
        gent_protocol::speech_catalog::SPEECH_CATALOG_CAPABILITY.into(),
        gent_protocol::agent_chat_receipt_lookup::AGENT_CHAT_RECEIPT_LOOKUP_CAPABILITY.into(),
        gent_protocol::AGENT_CHAT_PERMISSION_COMMAND_GRANTS_CAPABILITY.into(),
    ]);
    CapabilitySet(capabilities)
}

#[cfg(unix)]
pub(crate) type LocalStream = UnixStream;
#[cfg(windows)]
pub(crate) type LocalStream = NamedPipeClient;

#[path = "local_ipc_start.rs"]
mod start;
pub(crate) use start::connect_or_start;

fn daemon_command(daemon: PathBuf, data_dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::from(gent_types::hidden_command_with_flags(
        daemon,
        CREATE_NEW_PROCESS_GROUP,
    ));
    command
        .args(daemon_arguments_from(data_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.process_group(0);
    command
}

const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn daemon_arguments_from(data_dir: &Path) -> Vec<OsString> {
    vec![
        OsString::from("--data-dir"),
        data_dir.as_os_str().into(),
        OsString::from("--standalone-authority"),
    ]
}

async fn wait_for_spawned_connection(
    data_dir: &Path,
    child: &mut tokio::process::Child,
) -> Result<LocalStream, Box<dyn std::error::Error>> {
    wait_for_connection_until(data_dir, Some(child)).await
}

async fn wait_for_connection_until(
    data_dir: &Path,
    mut child: Option<&mut tokio::process::Child>,
) -> Result<LocalStream, Box<dyn std::error::Error>> {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            match connect(data_dir).await {
                Ok(stream) => return Ok(stream),
                #[cfg(windows)]
                Err(error) if !windows::endpoint_absent(&error) && !pipe_is_busy(&error) => {
                    return Err(
                        unavailable(format!("gentd endpoint connection failed: {error}")).into(),
                    );
                }
                Err(_) => {}
            }
            if let Some(child) = child.as_deref_mut() {
                if let Some(status) = child.try_wait()? {
                    return Err(unavailable(format!(
                        "gentd exited before becoming ready ({status})"
                    ))
                    .into());
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| unavailable("gentd did not become ready within 60 seconds"))?
}

#[cfg(unix)]
async fn connect(data_dir: &Path) -> Result<LocalStream, std::io::Error> {
    UnixStream::connect(local_socket_path(data_dir)).await
}

#[cfg(windows)]
fn connect(data_dir: &Path) -> std::future::Ready<Result<LocalStream, std::io::Error>> {
    std::future::ready(windows::open_candidates(data_dir, |pipe| {
        ClientOptions::new().open(pipe)
    }))
}

#[cfg(windows)]
fn pipe_is_busy(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(231)
}

fn unavailable(message: impl Into<String>) -> CliError {
    CliError::new(Failure::Unavailable, message)
}

pub(crate) fn default_daemon_binary() -> PathBuf {
    let name = if cfg!(windows) { "gentd.exe" } else { "gentd" };
    resolve_sibling_binary(name)
}

pub(crate) fn default_data_dir() -> PathBuf {
    resolve_default_data_dir()
}

#[cfg(all(test, unix))]
#[path = "local_ipc_tests.rs"]
mod tests;
