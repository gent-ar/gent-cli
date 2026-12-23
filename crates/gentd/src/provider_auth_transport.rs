//! Capability-gated local transport for secret-free provider authentication.
//!
//! The shipped observer never advertises this capability. This boundary is deliberately inert
//! until a future authority composition supplies a reviewed provider-auth runtime port.

use gent_protocol::{
    PROVIDER_AUTH_CAPABILITY, PROVIDER_AUTH_HANDOFF_CAPABILITY, PROVIDER_AUTH_LOGOUT_CAPABILITY,
    PROVIDER_AUTH_SIGN_IN_PAGE_CAPABILITY, ProviderAuthFrame, write_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    api::RuntimeApi,
    transport::{off_runtime, write_error},
};

/// Decodes and responds to one provider-auth request after capability negotiation.
pub(crate) async fn dispatch<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    if !capabilities
        .0
        .iter()
        .any(|capability| capability == PROVIDER_AUTH_CAPABILITY)
    {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<ProviderAuthFrame>(raw.clone()) else {
        return Ok(false);
    };
    if let Some((code, message)) = refusal(capabilities, &frame) {
        write_error(stream, code, &message).await?;
        return Ok(true);
    }
    match off_runtime(runtime, move |runtime| runtime.provider_auth(frame)).await? {
        Ok(response) => write_json_frame(stream, &response).await?,
        Err(message) => write_error(stream, "providerAuthRejected", &message).await?,
    }
    Ok(true)
}

pub(crate) fn refusal(
    capabilities: &CapabilitySet,
    frame: &ProviderAuthFrame,
) -> Option<(&'static str, String)> {
    if let Some(extension) = required_extension(frame)
        && !capabilities
            .0
            .iter()
            .any(|capability| capability == extension)
    {
        return Some((
            "unsupportedCapability",
            format!("provider authentication requires {extension}"),
        ));
    }
    if frame.validate().is_err() {
        return Some((
            "invalidProviderAuth",
            "provider authentication request is invalid".into(),
        ));
    }
    (!is_client_request(frame)).then(|| {
        (
            "invalidProviderAuth",
            "provider authentication response frames are server-only".into(),
        )
    })
}

const fn required_extension(frame: &ProviderAuthFrame) -> Option<&'static str> {
    match frame {
        ProviderAuthFrame::HandoffStatusRequest { .. }
        | ProviderAuthFrame::HandoffLoginRequest { .. }
        | ProviderAuthFrame::HandoffSelectMethod { .. }
        | ProviderAuthFrame::HandoffState { .. } => Some(PROVIDER_AUTH_HANDOFF_CAPABILITY),
        ProviderAuthFrame::HandoffSubmitCode { .. } => Some(PROVIDER_AUTH_SIGN_IN_PAGE_CAPABILITY),
        ProviderAuthFrame::LogoutRequest { .. } => Some(PROVIDER_AUTH_LOGOUT_CAPABILITY),
        _ => None,
    }
}

fn is_client_request(frame: &ProviderAuthFrame) -> bool {
    matches!(
        frame,
        ProviderAuthFrame::HandoffStatusRequest { .. }
            | ProviderAuthFrame::HandoffLoginRequest { .. }
            | ProviderAuthFrame::HandoffSelectMethod { .. }
            | ProviderAuthFrame::HandoffSubmitCode { .. }
            | ProviderAuthFrame::StatusRequest { .. }
            | ProviderAuthFrame::LoginRequest { .. }
            | ProviderAuthFrame::LogoutRequest { .. }
            | ProviderAuthFrame::SelectMethod { .. }
            | ProviderAuthFrame::Cancel { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::is_client_request;
    use gent_protocol::ProviderAuthFrame;
    use gent_types::ProviderAuthProvider;

    fn request() -> ProviderAuthFrame {
        ProviderAuthFrame::StatusRequest {
            request_id: "request-1".into(),
            provider: ProviderAuthProvider::Claude,
        }
    }

    #[test]
    fn only_client_request_variants_reach_the_runtime_port() {
        assert!(is_client_request(&request()));
        assert!(is_client_request(&ProviderAuthFrame::LoginRequest {
            request_id: "request-1".into(),
            provider: ProviderAuthProvider::Claude,
        }));
    }
}
