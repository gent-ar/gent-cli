use std::{sync::PoisonError, thread, time::Instant};

use gent_ports::ProviderUsageLedger;
use gent_types::{
    AgentChatProvider::{self, Claude, Codex},
    DEFAULT_PROVIDER_ACCOUNT_ID,
};

use super::ProviderAccountHost;

impl ProviderAccountHost {
    pub(crate) fn refresh_usage(&self) {
        let requested = Instant::now();
        let mut read_at = self
            .usage_read_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if read_at.is_some_and(|read_at| read_at >= requested) {
            return;
        }
        let added = self.accounts.ledger.provider_accounts().unwrap_or_default();
        let original = [Claude, Codex].map(|provider| (provider, DEFAULT_PROVIDER_ACCOUNT_ID));
        thread::scope(|scope| {
            for (provider, account_id) in original.into_iter().chain(
                added
                    .iter()
                    .map(|account| (account.provider, account.account_id.as_str())),
            ) {
                scope.spawn(move || self.refresh_account_usage(provider, account_id));
            }
        });
        *read_at = Some(Instant::now());
    }

    fn refresh_account_usage(&self, provider: AgentChatProvider, account_id: &str) {
        let Ok(port) = self.auth(provider, Some(account_id)) else {
            return;
        };
        let Ok(limits) = port.rate_limits(provider) else {
            return;
        };
        if let Err(error) = self
            .accounts
            .ledger
            .replace_provider_usage(provider, account_id, &limits)
        {
            eprintln!("gentd could not store the usage of account {account_id}: {error}");
        }
    }
}

#[cfg(test)]
#[path = "provider_account_usage_tests.rs"]
mod tests;
