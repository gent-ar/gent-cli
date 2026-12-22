use gent_protocol::ProviderAuthFrame;
use gent_types::{ProviderAuthLifecycle, ProviderAuthProvider, ProviderAuthStatus};

use super::{ProviderAuthPort, StandaloneProviderAuthPort};

pub(crate) struct FixedProviderAuth(pub(crate) ProviderAuthLifecycle);

impl ProviderAuthPort for FixedProviderAuth {
    fn exchange(&self, _: ProviderAuthFrame) -> Result<ProviderAuthFrame, String> {
        Err("unexpected auth frame".into())
    }

    fn check_status(&self, provider: ProviderAuthProvider) -> ProviderAuthStatus {
        ProviderAuthStatus {
            challenge_id: None,
            provider,
            binary_lock: None,
            lifecycle: self.0,
            selected_method: None,
            expires_at_unix_seconds: None,
        }
    }
}

impl StandaloneProviderAuthPort {
    pub(crate) fn for_test(executables: crate::provider_executables::ProviderExecutables) -> Self {
        let control = crate::ordinary_lifecycle_control::OrdinaryLifecycleControl::new();
        control.open_after_recovery();
        Self::new(executables).with_lifecycle_control(control)
    }
}
