use std::collections::BTreeMap;

use gent_ports::LedgerError;
use gent_types::{
    AgentChatProvider, AgentChatRejection, DEFAULT_PROVIDER_ACCOUNT_ID, HostEpoch, ProviderAccount,
    Receipt, ReceiptId, provider_account_label,
};

use super::super::SqliteLedger;
use super::super::agent_chat_queue_commands::receipted;
use super::super::agent_chat_read_ledger::provider as stored_provider;
use super::super::queries::storage_error;
use super::super::reviewed_plan_values::provider as provider_name;
use super::{command, conflict};

impl SqliteLedger {
    pub fn standard_provider_labels(
        &self,
    ) -> Result<BTreeMap<AgentChatProvider, String>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare("SELECT provider, label FROM provider_standard_labels")
            .map_err(storage_error)?;
        statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))
            .map_err(storage_error)?
            .map(|row| {
                let (provider, label) = row.map_err(storage_error)?;
                Ok((stored_provider(&provider)?, label))
            })
            .collect()
    }

    pub(super) fn rename_standard_account(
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
        let command = command(
            receipt_id,
            host_epoch,
            "providerAccountRename",
            serde_json::json!({ "provider": provider, "accountId": DEFAULT_PROVIDER_ACCOUNT_ID, "label": label }),
        )?;
        let receipt = receipted(self, &command, conflict(), |transaction| {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO provider_standard_labels (provider, label) VALUES (?1, ?2)",
                    [provider_name(provider), label],
                )
                .map(|_| ())
                .map_err(storage_error)
        })?;
        Ok((
            receipt,
            ProviderAccount {
                account_id: DEFAULT_PROVIDER_ACCOUNT_ID.into(),
                provider,
                label: label.into(),
                created_at_unix_ms: 0,
            },
        ))
    }
}
