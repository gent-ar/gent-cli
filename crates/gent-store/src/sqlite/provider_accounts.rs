use gent_ports::LedgerError;
use gent_types::{
    AgentChatProvider, AgentChatRejection, Command, DEFAULT_PROVIDER_ACCOUNT_ID, HostEpoch,
    MAX_ADDED_PROVIDER_ACCOUNTS, ProviderAccount, Receipt, ReceiptId, provider_account_label,
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use super::SqliteLedger;
use super::agent_chat_queue_commands::receipted;
use super::queries::storage_error;
use super::reviewed_plan_values::provider as provider_name;

pub(super) struct StoredAccount {
    pub(super) provider: String,
    pub(super) removed: bool,
}

impl SqliteLedger {
    pub fn provider_accounts(&self) -> Result<Vec<ProviderAccount>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare("SELECT account_id, provider, label, created_at_unix_ms FROM provider_accounts WHERE removed_at_unix_ms IS NULL ORDER BY provider, created_at_unix_ms, account_id")
            .map_err(storage_error)?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })
            .map_err(storage_error)?
            .map(|row| {
                let (account_id, provider, label, created_at_unix_ms) =
                    row.map_err(storage_error)?;
                Ok(ProviderAccount {
                    account_id,
                    provider: super::agent_chat_read_ledger::provider(&provider)?,
                    label,
                    created_at_unix_ms,
                })
            })
            .collect()
    }

    pub fn require_provider_account(
        &self,
        account_id: &str,
    ) -> Result<AgentChatProvider, LedgerError> {
        let stored = live(&*self.read()?, account_id)?;
        super::agent_chat_read_ledger::provider(&stored.provider)
    }

    pub fn run_provider_account(&self, run_id: &str) -> Result<Option<String>, LedgerError> {
        super::agent_chat_runs::account(&*self.read()?, run_id)
    }

    pub fn add_provider_account(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
        label: &str,
    ) -> Result<(Receipt, ProviderAccount), LedgerError> {
        if provider == AgentChatProvider::Claurst {
            return Err(LedgerError::Rejected(
                AgentChatRejection::ProviderAccountUnsupported,
            ));
        }
        let label = provider_account_label(label).map_err(LedgerError::Rejected)?;
        let account_id = account_identity(receipt_id);
        let command = command(
            receipt_id,
            host_epoch,
            "providerAccountAdd",
            serde_json::json!({ "provider": provider, "label": label }),
        )?;
        let receipt = receipted(self, &command, conflict(), |transaction| {
            let count: usize = transaction
                .query_row(
                    "SELECT COUNT(*) FROM provider_accounts WHERE provider = ?1 AND removed_at_unix_ms IS NULL",
                    [provider_name(provider)],
                    |row| row.get(0),
                )
                .map_err(storage_error)?;
            if count >= MAX_ADDED_PROVIDER_ACCOUNTS {
                return Err(LedgerError::Rejected(
                    AgentChatRejection::ProviderAccountLimitReached,
                ));
            }
            transaction
                .execute(
                    "INSERT INTO provider_accounts (account_id, provider, label, created_at_unix_ms) VALUES (?1, ?2, ?3, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
                    params![account_id, provider_name(provider), label],
                )
                .map(|_| ())
                .map_err(storage_error)
        })?;
        Ok((receipt, self.saved_account(&account_id, label)?))
    }

    pub fn rename_provider_account(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        provider: Option<AgentChatProvider>,
        account_id: &str,
        label: &str,
    ) -> Result<(Receipt, ProviderAccount), LedgerError> {
        if let (DEFAULT_PROVIDER_ACCOUNT_ID, Some(provider)) = (account_id, provider) {
            return self.rename_standard_account(receipt_id, host_epoch, provider, label);
        }
        let label = provider_account_label(label).map_err(LedgerError::Rejected)?;
        let command = command(
            receipt_id,
            host_epoch,
            "providerAccountRename",
            serde_json::json!({ "accountId": account_id, "label": label }),
        )?;
        let receipt = receipted(self, &command, conflict(), |transaction| {
            live(transaction, account_id)?;
            transaction
                .execute(
                    "UPDATE provider_accounts SET label = ?2 WHERE account_id = ?1",
                    params![account_id, label],
                )
                .map(|_| ())
                .map_err(storage_error)
        })?;
        Ok((receipt, self.saved_account(account_id, label)?))
    }

    fn saved_account(&self, account_id: &str, label: &str) -> Result<ProviderAccount, LedgerError> {
        let (provider, created_at_unix_ms) = self
            .read()?
            .query_row(
                "SELECT provider, created_at_unix_ms FROM provider_accounts WHERE account_id = ?1",
                [account_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)),
            )
            .map_err(storage_error)?;
        Ok(ProviderAccount {
            account_id: account_id.into(),
            provider: super::agent_chat_read_ledger::provider(&provider)?,
            label: label.into(),
            created_at_unix_ms,
        })
    }
}

pub(super) fn find(
    connection: &Connection,
    account_id: &str,
) -> Result<Option<StoredAccount>, LedgerError> {
    connection
        .query_row(
            "SELECT provider, removed_at_unix_ms IS NOT NULL FROM provider_accounts WHERE account_id = ?1",
            [account_id],
            |row| {
                Ok(StoredAccount {
                    provider: row.get(0)?,
                    removed: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(storage_error)
}

pub(super) fn live(
    connection: &Connection,
    account_id: &str,
) -> Result<StoredAccount, LedgerError> {
    let stored = find(connection, account_id)?.ok_or(LedgerError::Rejected(
        AgentChatRejection::ProviderAccountNotFound,
    ))?;
    if stored.removed {
        return Err(LedgerError::Rejected(
            AgentChatRejection::ProviderAccountRemoved,
        ));
    }
    Ok(stored)
}

fn account_identity(receipt_id: &ReceiptId) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gent-provider-account-v1\0");
    digest.update(receipt_id.0.as_bytes());
    format!("account-{:x}", digest.finalize())[..40].to_owned()
}

fn command(
    receipt_id: &ReceiptId,
    host_epoch: HostEpoch,
    kind: &str,
    payload: serde_json::Value,
) -> Result<Command, LedgerError> {
    if receipt_id.0.trim().is_empty() {
        return Err(LedgerError::Invariant(
            "provider account receipt is invalid".into(),
        ));
    }
    Ok(Command {
        receipt_id: receipt_id.clone(),
        idempotency_key: format!("provider-account:{}", receipt_id.0),
        host_epoch,
        kind: kind.into(),
        payload,
    })
}

fn conflict() -> LedgerError {
    LedgerError::Invariant("provider account receipt is bound to another change".into())
}

#[path = "provider_accounts_default.rs"]
mod default_account;
#[path = "provider_accounts_removal.rs"]
mod removal;
#[path = "provider_accounts_standard.rs"]
mod standard;

pub(super) use default_account::default_account;

#[cfg(test)]
#[path = "provider_accounts_tests.rs"]
mod tests;
