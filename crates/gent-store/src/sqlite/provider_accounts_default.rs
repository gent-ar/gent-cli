use std::collections::BTreeMap;

use gent_ports::LedgerError;
use gent_types::{
    AgentChatProvider, AgentChatRejection, DEFAULT_PROVIDER_ACCOUNT_ID, HostEpoch, Receipt,
    ReceiptId,
};
use rusqlite::{Connection, OptionalExtension};

use super::super::SqliteLedger;
use super::super::agent_chat_queue_commands::receipted;
use super::super::queries::storage_error;
use super::super::reviewed_plan_values::provider as provider_name;
use super::{command, conflict, live};

impl SqliteLedger {
    pub fn default_provider_accounts(
        &self,
    ) -> Result<BTreeMap<AgentChatProvider, String>, LedgerError> {
        let mut defaults = BTreeMap::new();
        for provider in [AgentChatProvider::Claude, AgentChatProvider::Codex] {
            if let Some(account_id) = self.default_provider_account(provider)? {
                defaults.insert(provider, account_id);
            }
        }
        Ok(defaults)
    }

    pub fn default_provider_account(
        &self,
        provider: AgentChatProvider,
    ) -> Result<Option<String>, LedgerError> {
        default_account(&*self.read()?, provider_name(provider))
    }

    pub fn set_default_provider_account(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        provider: AgentChatProvider,
        account_id: &str,
    ) -> Result<Receipt, LedgerError> {
        if provider == AgentChatProvider::Claurst {
            return Err(LedgerError::Rejected(
                AgentChatRejection::ProviderAccountUnsupported,
            ));
        }
        let command = command(
            receipt_id,
            host_epoch,
            "providerAccountDefault",
            serde_json::json!({ "provider": provider, "accountId": account_id }),
        )?;
        let provider = provider_name(provider);
        receipted(self, &command, conflict(), |transaction| {
            if account_id == DEFAULT_PROVIDER_ACCOUNT_ID {
                transaction.execute(
                    "DELETE FROM provider_default_accounts WHERE provider = ?1",
                    [provider],
                )
            } else if live(transaction, account_id)?.provider == provider {
                transaction.execute(
                    "INSERT OR REPLACE INTO provider_default_accounts (provider, account_id) VALUES (?1, ?2)",
                    [provider, account_id],
                )
            } else {
                return Err(LedgerError::Rejected(
                    AgentChatRejection::ProviderAccountNotFound,
                ));
            }
            .map(|_| ())
            .map_err(storage_error)
        })
    }
}

pub(in crate::sqlite) fn default_account(
    connection: &Connection,
    provider: &str,
) -> Result<Option<String>, LedgerError> {
    connection
        .query_row(
            "SELECT d.account_id FROM provider_default_accounts d JOIN provider_accounts a ON a.account_id = d.account_id WHERE d.provider = ?1 AND a.removed_at_unix_ms IS NULL",
            [provider],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}
