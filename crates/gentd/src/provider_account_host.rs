use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Instant,
};

use gent_ports::Ledger;
use gent_protocol::{ProviderAccountsFrame, ProviderAuthFrame};
use gent_types::{AgentChatProvider, DEFAULT_PROVIDER_ACCOUNT_ID, ProviderAuthProvider};

use super::{ProviderAccountError, ProviderAccounts};
use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    provider_auth_api::{ProviderAuthPort, StandaloneProviderAuthPort},
};

#[path = "provider_account_default_auth.rs"]
mod default_auth;
#[path = "provider_account_removal.rs"]
mod removal;
#[path = "provider_account_usage.rs"]
mod usage;

pub(crate) struct ProviderAccountHost {
    accounts: ProviderAccounts,
    auth: StandaloneProviderAuthPort,
    ports: Mutex<HashMap<String, StandaloneProviderAuthPort>>,
    usage_read_at: Mutex<Option<Instant>>,
    stop_idle: Box<dyn Fn() + Send + Sync>,
}

impl From<ProviderAccountError> for AgentChatIntentError {
    fn from(error: ProviderAccountError) -> Self {
        match error {
            ProviderAccountError::Rejected(rejection) => rejection.into(),
            ProviderAccountError::Ledger(error) => gent_runtime::RuntimeError::Ledger(error).into(),
            ProviderAccountError::Directory
            | ProviderAccountError::Settings
            | ProviderAccountError::RemovalUnfinished => {
                Self::coded("providerAccountUnavailable", &error.to_string())
            }
        }
    }
}

impl ProviderAccountHost {
    pub(crate) fn new(
        accounts: ProviderAccounts,
        auth: StandaloneProviderAuthPort,
        stop_idle: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            accounts,
            auth,
            ports: Mutex::default(),
            usage_read_at: Mutex::default(),
            stop_idle: Box::new(stop_idle),
        }
    }

    pub(crate) const fn accounts(&self) -> &ProviderAccounts {
        &self.accounts
    }

    pub(crate) fn auth(
        &self,
        provider: AgentChatProvider,
        account_id: Option<&str>,
    ) -> Result<StandaloneProviderAuthPort, ProviderAccountError> {
        let Some(account_id) = account_id.filter(|id| *id != DEFAULT_PROVIDER_ACCOUNT_ID) else {
            return Ok(self.auth.clone());
        };
        let mut ports = self.ports();
        self.accounts.require_account(provider, account_id)?;
        if let Some(port) = ports.get(account_id) {
            return Ok(port.clone());
        }
        let port = self
            .auth
            .for_home(self.accounts.home(provider, Some(account_id))?);
        ports.insert(account_id.to_owned(), port.clone());
        Ok(port)
    }

    pub(crate) fn exchange(
        &self,
        frame: ProviderAccountsFrame,
    ) -> Result<ProviderAccountsFrame, AgentChatIntentError> {
        let ledger = &self.accounts.ledger;
        let host_epoch = ledger
            .host_ingress()
            .map_err(ProviderAccountError::from)?
            .epoch;
        Ok(match frame {
            ProviderAccountsFrame::ListProviderAccounts { request_id } => {
                ProviderAccountsFrame::ProviderAccounts {
                    request_id,
                    accounts: ledger
                        .provider_accounts()
                        .map_err(ProviderAccountError::from)?,
                    defaults: Some(
                        ledger
                            .default_provider_accounts()
                            .map_err(ProviderAccountError::from)?,
                    ),
                    standard_labels: ledger
                        .standard_provider_labels()
                        .map_err(ProviderAccountError::from)?,
                }
            }
            ProviderAccountsFrame::SetDefaultProviderAccount {
                request_id,
                receipt_id,
                provider,
                account_id,
            } => ProviderAccountsFrame::DefaultProviderAccountSet {
                request_id,
                receipt: ledger
                    .set_default_provider_account(&receipt_id, host_epoch, provider, &account_id)
                    .map_err(ProviderAccountError::from)?,
                provider,
                account_id,
            },
            ProviderAccountsFrame::AddProviderAccount {
                request_id,
                receipt_id,
                provider,
                label,
            } => {
                let (receipt, account) = ledger
                    .add_provider_account(&receipt_id, host_epoch, provider, &label)
                    .map_err(ProviderAccountError::from)?;
                ProviderAccountsFrame::ProviderAccountSaved {
                    request_id,
                    receipt,
                    account,
                }
            }
            ProviderAccountsFrame::RenameProviderAccount {
                request_id,
                receipt_id,
                provider,
                account_id,
                label,
            } => {
                let (receipt, account) = ledger
                    .rename_provider_account(&receipt_id, host_epoch, provider, &account_id, &label)
                    .map_err(ProviderAccountError::from)?;
                ProviderAccountsFrame::ProviderAccountSaved {
                    request_id,
                    receipt,
                    account,
                }
            }
            ProviderAccountsFrame::RemoveProviderAccount {
                request_id,
                receipt_id,
                account_id,
            } => {
                let (receipt, sign_out) = self.remove(&receipt_id, host_epoch, &account_id)?;
                ProviderAccountsFrame::ProviderAccountRemoved {
                    request_id,
                    receipt,
                    account_id,
                    sign_out,
                }
            }
            ProviderAccountsFrame::AccountAuth { account_id, frame } => {
                ProviderAccountsFrame::AccountAuth {
                    frame: Box::new(self.account_auth(&account_id, *frame)?),
                    account_id,
                }
            }
            ProviderAccountsFrame::ProviderAccounts { .. }
            | ProviderAccountsFrame::DefaultProviderAccountSet { .. }
            | ProviderAccountsFrame::ProviderAccountSaved { .. }
            | ProviderAccountsFrame::ProviderAccountRemoved { .. } => {
                return Err("provider account response frames are server-only".into());
            }
        })
    }

    fn account_auth(
        &self,
        account_id: &str,
        frame: ProviderAuthFrame,
    ) -> Result<ProviderAuthFrame, AgentChatIntentError> {
        let port = if account_id == DEFAULT_PROVIDER_ACCOUNT_ID {
            self.auth.clone()
        } else {
            let provider = match named_provider(&frame) {
                Some(provider) => agent_provider(provider),
                None => self
                    .accounts
                    .ledger
                    .require_provider_account(account_id)
                    .map_err(ProviderAccountError::from)?,
            };
            self.auth(provider, Some(account_id))?
        };
        port.exchange(frame)
            .map_err(|message| AgentChatIntentError::coded("providerAuthRejected", &message))
    }

    fn ports(&self) -> MutexGuard<'_, HashMap<String, StandaloneProviderAuthPort>> {
        self.ports.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

const fn named_provider(frame: &ProviderAuthFrame) -> Option<ProviderAuthProvider> {
    match frame {
        ProviderAuthFrame::HandoffStatusRequest { provider, .. }
        | ProviderAuthFrame::HandoffLoginRequest { provider, .. }
        | ProviderAuthFrame::StatusRequest { provider, .. }
        | ProviderAuthFrame::LoginRequest { provider, .. }
        | ProviderAuthFrame::LogoutRequest { provider, .. } => Some(*provider),
        _ => None,
    }
}

const fn agent_provider(provider: ProviderAuthProvider) -> AgentChatProvider {
    match provider {
        ProviderAuthProvider::Claude => AgentChatProvider::Claude,
        ProviderAuthProvider::Codex => AgentChatProvider::Codex,
    }
}

#[cfg(test)]
#[path = "provider_account_host_tests.rs"]
mod tests;
