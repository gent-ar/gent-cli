use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use gent_drivers::ProviderHome;
use gent_ports::{LedgerError, PortError, PublicProviderRunError};
use gent_store::SqliteLedger;
use gent_types::{AgentChatProvider, AgentChatRejection, DEFAULT_PROVIDER_ACCOUNT_ID};

#[path = "provider_account_directory.rs"]
pub(crate) mod directory;
#[path = "provider_account_host.rs"]
pub(crate) mod host;
#[path = "provider_account_settings.rs"]
mod settings;

pub(crate) use settings::UserHomes;

#[derive(Clone, Debug)]
pub(crate) struct ProviderAccounts {
    ledger: SqliteLedger,
    root: PathBuf,
    user: UserHomes,
    open: Arc<Mutex<HashMap<String, Arc<Path>>>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProviderAccountError {
    #[error(transparent)]
    Rejected(#[from] AgentChatRejection),
    #[error(transparent)]
    Ledger(LedgerError),
    #[error("the provider account directory is unavailable")]
    Directory,
    #[error(
        "your own settings for this provider could not be read, so the account cannot start with your rules"
    )]
    Settings,
    #[error("the account is removed; gentd finishes its sign-out at the next start")]
    RemovalUnfinished,
}

impl From<LedgerError> for ProviderAccountError {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::Rejected(rejection) => Self::Rejected(rejection),
            error => Self::Ledger(error),
        }
    }
}

impl From<ProviderAccountError> for PublicProviderRunError {
    fn from(error: ProviderAccountError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<ProviderAccountError> for PortError {
    fn from(error: ProviderAccountError) -> Self {
        Self::Unavailable(error.to_string())
    }
}

impl ProviderAccounts {
    pub(crate) fn new(ledger: SqliteLedger, data_dir: &Path, user: UserHomes) -> Self {
        let data_dir = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        Self {
            ledger,
            root: data_dir.join("accounts"),
            user,
            open: Arc::default(),
        }
    }

    pub(crate) fn home(
        &self,
        provider: AgentChatProvider,
        account_id: Option<&str>,
    ) -> Result<ProviderHome, ProviderAccountError> {
        let Some(account_id) = account_id.filter(|id| *id != DEFAULT_PROVIDER_ACCOUNT_ID) else {
            return Ok(ProviderHome::Default);
        };
        let mut open = self.open();
        self.require_account(provider, account_id)?;
        let path = self.directory(provider, account_id)?;
        settings::share(&self.user, provider, &path).map_err(|_| ProviderAccountError::Settings)?;
        Ok(lease(&mut open, account_id, path))
    }

    fn prepared(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<ProviderHome, ProviderAccountError> {
        let mut open = self.open();
        let path = self.directory(provider, account_id)?;
        Ok(lease(&mut open, account_id, path))
    }

    fn directory(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<PathBuf, ProviderAccountError> {
        directory::prepare(&self.root, provider, account_id)
            .map_err(|_| ProviderAccountError::Directory)
    }

    pub(crate) fn require_account(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<(), ProviderAccountError> {
        (account_id == DEFAULT_PROVIDER_ACCOUNT_ID
            || self.ledger.require_provider_account(account_id)? == provider)
            .then_some(())
            .ok_or_else(|| AgentChatRejection::ProviderAccountNotFound.into())
    }

    pub(crate) fn require_usable(
        &self,
        provider: AgentChatProvider,
        account_id: Option<&str>,
        workspace: Option<&Path>,
    ) -> Result<(), ProviderAccountError> {
        let account_id = account_id.unwrap_or(DEFAULT_PROVIDER_ACCOUNT_ID);
        self.require_account(provider, account_id)?;
        let Some(workspace) = workspace else {
            return Ok(());
        };
        if directory::contains(&self.root, workspace) {
            return Err(AgentChatRejection::WorkspaceInsideProviderAccounts.into());
        }
        if account_id != DEFAULT_PROVIDER_ACCOUNT_ID && directory::contains(workspace, &self.root) {
            return Err(AgentChatRejection::ProviderAccountInsideWorkspace.into());
        }
        Ok(())
    }

    pub(crate) fn default_account(
        &self,
        provider: AgentChatProvider,
    ) -> Result<Option<String>, ProviderAccountError> {
        Ok(self.ledger.default_provider_account(provider)?)
    }

    pub(crate) fn default_home(
        &self,
        provider: AgentChatProvider,
    ) -> Result<ProviderHome, ProviderAccountError> {
        self.home(provider, self.default_account(provider)?.as_deref())
    }

    pub(crate) fn run_account_is_removed(&self, run_id: &str) -> Result<bool, LedgerError> {
        let Some(account_id) = self.ledger.run_provider_account(run_id)? else {
            return Ok(false);
        };
        match self.ledger.require_provider_account(&account_id) {
            Ok(_) => Ok(false),
            Err(LedgerError::Rejected(_)) => Ok(true),
            Err(error) => Err(error),
        }
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, Arc<Path>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn lease(open: &mut HashMap<String, Arc<Path>>, account_id: &str, path: PathBuf) -> ProviderHome {
    ProviderHome::Account(Arc::clone(
        open.entry(account_id.to_owned())
            .or_insert_with(|| path.into()),
    ))
}

pub(crate) fn account_home(
    accounts: Option<&ProviderAccounts>,
    provider: AgentChatProvider,
    account_id: Option<&str>,
    workspace: Option<&Path>,
) -> Result<ProviderHome, ProviderAccountError> {
    let Some(accounts) = accounts else {
        return account_id
            .is_none()
            .then_some(ProviderHome::Default)
            .ok_or(ProviderAccountError::Directory);
    };
    accounts.require_usable(provider, account_id, workspace)?;
    accounts.home(provider, account_id)
}

#[cfg(test)]
#[path = "provider_account_launch_tests.rs"]
mod launch_tests;
#[cfg(test)]
#[path = "provider_account_test_support.rs"]
pub(crate) mod test_support;
#[cfg(test)]
#[path = "provider_accounts_tests.rs"]
mod tests;
