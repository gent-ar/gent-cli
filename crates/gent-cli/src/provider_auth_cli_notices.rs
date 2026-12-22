use gent_protocol::ProviderAuthFrame;
use gent_types::{ProviderAuthLifecycle, ProviderAuthProvider};

pub(super) fn login_notice(
    provider: ProviderAuthProvider,
    frame: ProviderAuthFrame,
) -> Result<String, String> {
    let label = label(provider);
    let (ProviderAuthFrame::Status { status, .. }
    | ProviderAuthFrame::SelectionAccepted { status, .. }) = frame
    else {
        return Err("gentd returned an invalid provider authentication response".into());
    };
    match status.lifecycle {
        ProviderAuthLifecycle::NotInstalled => Err(format!(
            "{label} is not installed in the managed runtime. Start a {label} conversation first."
        )),
        ProviderAuthLifecycle::Authenticated => Ok(format!(
            "{label} is authenticated. You can continue this conversation."
        )),
        ProviderAuthLifecycle::Verifying => Ok(format!(
            "{label} sign-in is active in your browser. Gentd will verify it when you return."
        )),
        ProviderAuthLifecycle::Checking => Err(format!(
            "Gentd is still checking {label}. Run `gent auth status {} --wait`, then try again.",
            label.to_lowercase()
        )),
        ProviderAuthLifecycle::Cancelled => Err(format!("{label} sign-in was cancelled.")),
        ProviderAuthLifecycle::Expired | ProviderAuthLifecycle::TimedOut => {
            Err(format!("{label} sign-in expired. Run /login to try again."))
        }
        ProviderAuthLifecycle::ProviderChanged => Err(format!(
            "{label} changed during sign-in. Run /login to try again."
        )),
        ProviderAuthLifecycle::Failed => Err(format!("{label} sign-in could not be started.")),
        _ => Err(format!("{label} is not authenticated.")),
    }
}

const fn label(provider: ProviderAuthProvider) -> &'static str {
    match provider {
        ProviderAuthProvider::Claude => "Claude",
        ProviderAuthProvider::Codex => "Codex",
    }
}

pub(super) fn logout_notice(
    provider: ProviderAuthProvider,
    frame: &ProviderAuthFrame,
) -> Result<String, String> {
    let label = label(provider);
    let ProviderAuthFrame::Status { status, .. } = frame else {
        return Err("gentd returned an invalid provider authentication response".into());
    };
    match status.lifecycle {
        ProviderAuthLifecycle::Unauthenticated => Ok(format!("Signed out of {label}.")),
        ProviderAuthLifecycle::NotInstalled => Err(format!(
            "{label} is not installed in the managed runtime. Start a {label} conversation first."
        )),
        ProviderAuthLifecycle::Authenticated => {
            Err(format!("{label} is still signed in after sign-out."))
        }
        _ => Err(format!("{label} sign-out could not be confirmed.")),
    }
}
