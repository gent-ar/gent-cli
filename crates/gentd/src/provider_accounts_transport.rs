use gent_protocol::{
    PROVIDER_ACCOUNTS_CAPABILITY, PROVIDER_DEFAULT_ACCOUNT_CAPABILITY,
    PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY, ProviderAccountsFrame, write_json_frame,
};
use gent_types::CapabilitySet;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::{
    api::RuntimeApi,
    provider_auth_transport::refusal,
    transport::{off_runtime, write_error},
};

pub(super) async fn dispatch<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    let negotiated = |name: &str| capabilities.0.iter().any(|capability| capability == name);
    if !negotiated(PROVIDER_ACCOUNTS_CAPABILITY) {
        return Ok(false);
    }
    let Ok(frame) = serde_json::from_value::<ProviderAccountsFrame>(raw.clone()) else {
        return Ok(false);
    };
    let has_defaults = negotiated(PROVIDER_DEFAULT_ACCOUNT_CAPABILITY);
    let has_standard_labels = negotiated(PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY);
    if match frame {
        ProviderAccountsFrame::SetDefaultProviderAccount { .. } => !has_defaults,
        ProviderAccountsFrame::RenameProviderAccount {
            provider: Some(_), ..
        } => !has_standard_labels,
        _ => false,
    } {
        return Ok(false);
    }
    if let ProviderAccountsFrame::AccountAuth { frame, .. } = &frame
        && let Some((code, message)) = refusal(capabilities, frame)
    {
        write_error(stream, code, &message).await?;
        return Ok(true);
    }
    let Some(host) = runtime.provider_accounts_port() else {
        return Ok(false);
    };
    match off_runtime(runtime, move |_| host.exchange(frame)).await? {
        Ok(mut reply) => {
            if let ProviderAccountsFrame::ProviderAccounts {
                defaults,
                standard_labels,
                ..
            } = &mut reply
            {
                *defaults = defaults.take().filter(|_| has_defaults);
                standard_labels.retain(|_, _| has_standard_labels);
            }
            write_json_frame(stream, &reply).await?;
        }
        Err(error) => error.write(stream).await?,
    }
    Ok(true)
}

#[cfg(test)]
#[path = "provider_accounts_transport_tests.rs"]
mod tests;
