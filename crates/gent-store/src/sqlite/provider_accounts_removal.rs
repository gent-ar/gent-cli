use gent_ports::LedgerError;
use gent_types::{
    AgentChatProvider, AgentChatRejection, HostEpoch, ProviderAccountSignOut, Receipt, ReceiptId,
};
use rusqlite::{Connection, Transaction};

use super::super::SqliteLedger;
use super::super::agent_chat_queue_commands::receipted;
use super::super::queries::storage_error;
use super::{command, conflict, find, live};

impl SqliteLedger {
    pub fn removed_provider_accounts(
        &self,
    ) -> Result<Vec<(AgentChatProvider, String)>, LedgerError> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT account_id, provider FROM provider_accounts WHERE removed_at_unix_ms IS NOT NULL")
            .map_err(storage_error)?;
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage_error)?
            .map(|row| {
                let (account_id, provider) = row.map_err(storage_error)?;
                Ok((
                    super::super::agent_chat_read_ledger::provider(&provider)?,
                    account_id,
                ))
            })
            .collect()
    }

    pub fn begin_provider_account_removal(
        &self,
        receipt_id: &ReceiptId,
        host_epoch: HostEpoch,
        account_id: &str,
    ) -> Result<(Receipt, AgentChatProvider), LedgerError> {
        let command = command(
            receipt_id,
            host_epoch,
            "providerAccountRemove",
            serde_json::json!({ "accountId": account_id }),
        )?;
        let receipt = receipted(self, &command, conflict(), |transaction| {
            live(transaction, account_id)?;
            require_idle(transaction, account_id)?;
            cancel_resumes(transaction, account_id)?;
            transaction
                .execute(
                    "UPDATE provider_accounts SET removed_at_unix_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER) WHERE account_id = ?1",
                    [account_id],
                )
                .map_err(storage_error)?;
            transaction
                .execute(
                    "DELETE FROM provider_account_rate_limits WHERE account_id = ?1",
                    [account_id],
                )
                .map(|_| ())
                .map_err(storage_error)
        })?;
        let stored = find(&*self.lock()?, account_id)?.ok_or(LedgerError::Rejected(
            AgentChatRejection::ProviderAccountNotFound,
        ))?;
        Ok((
            receipt,
            super::super::agent_chat_read_ledger::provider(&stored.provider)?,
        ))
    }

    pub fn provider_account_sign_out(
        &self,
        account_id: &str,
    ) -> Result<Option<ProviderAccountSignOut>, LedgerError> {
        self.lock()?
            .query_row(
                "SELECT sign_out FROM provider_accounts WHERE account_id = ?1",
                [account_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .map_err(storage_error)
            .map(|stored| {
                stored.map(|value| {
                    if value == "signedOut" {
                        ProviderAccountSignOut::SignedOut
                    } else {
                        ProviderAccountSignOut::NotConfirmed
                    }
                })
            })
    }

    pub fn record_provider_account_sign_out(
        &self,
        account_id: &str,
        observed: ProviderAccountSignOut,
    ) -> Result<ProviderAccountSignOut, LedgerError> {
        let value = match observed {
            ProviderAccountSignOut::SignedOut => "signedOut",
            ProviderAccountSignOut::NotConfirmed => "notConfirmed",
        };
        self.lock()?
            .execute(
                "UPDATE provider_accounts SET sign_out = ?2 WHERE account_id = ?1 AND removed_at_unix_ms IS NOT NULL AND sign_out IS NULL",
                [account_id, value],
            )
            .map_err(storage_error)?;
        Ok(self
            .provider_account_sign_out(account_id)?
            .unwrap_or(observed))
    }
}

fn require_idle(connection: &Connection, account_id: &str) -> Result<(), LedgerError> {
    let open: bool = connection
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_run_accounts a JOIN turns t ON t.run_id = a.run_id WHERE a.account_id = ?1 AND {})",
                super::super::liveness::turn_open("t")
            ),
            [account_id],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    (!open).then_some(()).ok_or(LedgerError::Rejected(
        AgentChatRejection::ProviderAccountInUse,
    ))
}

fn cancel_resumes(transaction: &Transaction<'_>, account_id: &str) -> Result<(), LedgerError> {
    let mut statement = transaction
        .prepare("SELECT DISTINCT r.conversation_id FROM agent_chat_run_accounts a JOIN runs r ON r.run_id = a.run_id WHERE a.account_id = ?1 AND NOT EXISTS (SELECT 1 FROM runs n WHERE n.conversation_id = r.conversation_id AND n.rowid > r.rowid)")
        .map_err(storage_error)?;
    let conversations = statement
        .query_map([account_id], |row| row.get::<_, String>(0))
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    conversations.iter().try_for_each(|conversation| {
        super::super::usage_limit_resume::cancel(transaction, conversation)
    })
}
