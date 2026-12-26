use std::sync::Arc;

use gent_protocol::ProviderAuthFrame;
use gent_types::{ProviderAuthLifecycle, ProviderAuthProvider, ProviderAuthStatus};

use super::{ProviderAccountHost, agent_provider};
use crate::provider_auth_api::{ProviderAuthPort, StandaloneProviderAuthPort, unlocked};

struct DefaultAccountAuth(Arc<ProviderAccountHost>);

impl ProviderAccountHost {
    pub(crate) fn default_account_auth(self: &Arc<Self>) -> Arc<dyn ProviderAuthPort> {
        Arc::new(DefaultAccountAuth(Arc::clone(self)))
    }
}

impl DefaultAccountAuth {
    fn port(&self, provider: ProviderAuthProvider) -> Result<StandaloneProviderAuthPort, String> {
        let provider = agent_provider(provider);
        self.0
            .accounts
            .default_account(provider)
            .and_then(|account_id| self.0.auth(provider, account_id.as_deref()))
            .map_err(|error| error.to_string())
    }
}

impl ProviderAuthPort for DefaultAccountAuth {
    fn exchange(&self, _: ProviderAuthFrame) -> Result<ProviderAuthFrame, String> {
        Err("the default account answers only for its sign-in state".into())
    }

    fn check_status(&self, provider: ProviderAuthProvider) -> ProviderAuthStatus {
        self.port(provider).map_or_else(
            |_| unlocked(provider, ProviderAuthLifecycle::Failed),
            |port| port.check_status(provider),
        )
    }

    fn settled_lifecycle(&self, provider: ProviderAuthProvider) -> Option<ProviderAuthLifecycle> {
        self.port(provider)
            .map_or(Some(ProviderAuthLifecycle::Failed), |port| {
                port.settled_lifecycle(provider)
            })
    }
}
