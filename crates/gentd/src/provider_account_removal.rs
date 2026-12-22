use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use gent_types::{AgentChatProvider, HostEpoch, ProviderAccountSignOut, Receipt, ReceiptId};

use super::ProviderAccountHost;
use crate::{
    provider_accounts::{ProviderAccountError, directory},
    provider_auth_api::StandaloneProviderAuthPort,
};

const DRAIN_WINDOW: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const DRAIN_POLL: Duration = Duration::from_millis(20);
const ENTRY_AND_PORT: usize = 2;

impl ProviderAccountHost {
    pub(super) fn remove(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        account_id: &str,
    ) -> Result<(Receipt, ProviderAccountSignOut), ProviderAccountError> {
        let (receipt, provider) = self
            .accounts
            .ledger
            .begin_provider_account_removal(receipt_id, host_epoch, account_id)?;
        Ok((receipt, self.finish_removal(provider, account_id)?))
    }

    pub(crate) fn finish_removals(&self) {
        let removed = self.accounts.ledger.removed_provider_accounts();
        for (provider, account_id) in removed.unwrap_or_default() {
            if let Err(error) = self.finish_removal(provider, &account_id) {
                eprintln!("gentd could not finish removing account {account_id}: {error}");
            }
        }
    }

    fn finish_removal(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<ProviderAccountSignOut, ProviderAccountError> {
        let ledger = &self.accounts.ledger;
        let sign_out = if let Some(sign_out) = ledger.provider_account_sign_out(account_id)? {
            sign_out
        } else {
            let observed = self.sign_out(provider, account_id)?;
            ledger.record_provider_account_sign_out(account_id, observed)?
        };
        self.accounts.open().remove(account_id);
        self.delete(provider, account_id);
        Ok(sign_out)
    }

    fn sign_out(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<ProviderAccountSignOut, ProviderAccountError> {
        let port = self.ports().remove(account_id);
        (self.stop_idle)();
        let Ok(home) = self.accounts.prepared(provider, account_id) else {
            if let Some(port) = port {
                port.end_logins();
            }
            return Ok(ProviderAccountSignOut::NotConfirmed);
        };
        let port = port.unwrap_or_else(|| self.auth.for_home(home));
        self.stop_processes(account_id, &port);
        let observed = port
            .sign_out(provider)
            .map_err(|_| ProviderAccountError::RemovalUnfinished);
        port.end_logins();
        observed
    }

    fn stop_processes(&self, account_id: &str, port: &StandaloneProviderAuthPort) {
        let deadline = Instant::now() + DRAIN_WINDOW;
        loop {
            port.end_logins();
            let in_use = self
                .accounts
                .open()
                .get(account_id)
                .is_some_and(|home| Arc::strong_count(home) > ENTRY_AND_PORT);
            if !in_use {
                return;
            }
            if Instant::now() >= deadline {
                eprintln!("a process of removed account {account_id} is still running");
                return;
            }
            thread::sleep(DRAIN_POLL);
        }
    }

    fn delete(&self, provider: AgentChatProvider, account_id: &str) {
        let deadline = Instant::now() + DRAIN_WINDOW;
        while directory::delete(&self.accounts.root, provider, account_id).is_err() {
            if Instant::now() >= deadline {
                eprintln!(
                    "gentd will delete the directory of removed account {account_id} at its next start"
                );
                return;
            }
            thread::sleep(DRAIN_POLL);
        }
    }
}
