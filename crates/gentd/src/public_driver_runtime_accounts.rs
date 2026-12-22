use std::path::Path;

use gent_drivers::ProviderHome;
use gent_ports::{AgentChatReadLedger, PublicProviderRunError};
use gent_runtime::RuntimeError;
use gent_types::AgentChatProvider;

use super::PublicDriversRuntime;
use crate::provider_accounts::{ProviderAccounts, account_home};

impl<L, D, R> PublicDriversRuntime<L, D, R> {
    pub(crate) fn with_accounts(mut self, accounts: Option<ProviderAccounts>) -> Self {
        self.accounts = accounts;
        self
    }

    pub(crate) fn account_is_removed(&self, run_id: &str) -> Result<bool, RuntimeError> {
        self.accounts
            .as_ref()
            .map_or(Ok(false), |accounts| {
                accounts.run_account_is_removed(run_id)
            })
            .map_err(RuntimeError::from)
    }
}

impl<L: AgentChatReadLedger, D, R> PublicDriversRuntime<L, D, R> {
    pub(crate) fn home_for_run(
        &self,
        provider: AgentChatProvider,
        conversation_id: &str,
        run_id: &str,
        workspace: &Path,
    ) -> Result<ProviderHome, RuntimeError> {
        let account_id = self.reads.run_account(conversation_id, run_id)?;
        account_home(
            self.accounts.as_ref(),
            provider,
            account_id.as_deref(),
            Some(workspace),
        )
        .map_err(|error| PublicProviderRunError::from(error).into())
    }
}
