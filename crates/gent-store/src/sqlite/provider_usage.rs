use gent_ports::{LedgerError, ProviderUsageLedger};
use gent_types::{
    AgentChatProvider, DEFAULT_PROVIDER_ACCOUNT_ID, ProviderRateLimit, ProviderUsage,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::SqliteLedger;
use super::queries::storage_error;
use super::reviewed_plan_values::provider as provider_name;

const COLUMNS: &str = "SELECT limit_window, window_minutes, used_percent, resets_at, exhausted";

impl ProviderUsageLedger for SqliteLedger {
    fn record_provider_rate_limit(
        &self,
        provider: AgentChatProvider,
        run_id: &str,
        limit: &ProviderRateLimit,
    ) -> Result<(), LedgerError> {
        let connection = self.lock()?;
        let account = super::agent_chat_runs::account(&connection, run_id)?
            .unwrap_or_else(|| DEFAULT_PROVIDER_ACCOUNT_ID.into());
        let known = connection
            .query_row(
                &format!(
                    "{COLUMNS} FROM provider_account_rate_limits WHERE provider = ?1 AND account_id = ?2 AND limit_window = ?3"
                ),
                params![provider_name(provider), account, limit.window],
                decode,
            )
            .optional()
            .map_err(storage_error)?;
        let mut next = limit.clone();
        if let Some(known) = known
            .as_ref()
            .filter(|known| known.resets_at == next.resets_at)
        {
            next.used_percent = next.used_percent.or(known.used_percent);
        }
        if known.as_ref() == Some(&next) {
            return Ok(());
        }
        store(&connection, provider, &account, &next)
    }

    fn replace_provider_usage(
        &self,
        provider: AgentChatProvider,
        account_id: &str,
        limits: &[ProviderRateLimit],
    ) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage_error)?;
        if account_id != DEFAULT_PROVIDER_ACCOUNT_ID {
            super::provider_accounts::live(&transaction, account_id)?;
        }
        transaction
            .execute(
                "DELETE FROM provider_account_rate_limits WHERE provider = ?1 AND account_id = ?2",
                [provider_name(provider), account_id],
            )
            .map_err(storage_error)?;
        for limit in limits {
            store(&transaction, provider, account_id, limit)?;
        }
        transaction.commit().map_err(storage_error)
    }

    fn provider_usage(&self) -> Result<Vec<ProviderUsage>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare_cached(&format!(
                "{COLUMNS}, provider, updated_at_unix_ms, NULLIF(account_id, 'default') AS account FROM provider_account_rate_limits WHERE resets_at IS NULL OR resets_at > unixepoch() ORDER BY provider, account, window_minutes, limit_window"
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(5)?,
                    row.get::<_, u64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    decode(row)?,
                ))
            })
            .map_err(storage_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let mut usage: Vec<ProviderUsage> = Vec::new();
        for (name, updated_at_unix_ms, account_id, limit) in rows {
            let provider = super::agent_chat_read_ledger::provider(&name)?;
            match usage
                .last_mut()
                .filter(|last| last.provider == provider && last.account_id == account_id)
            {
                Some(last) => {
                    last.updated_at_unix_ms = last.updated_at_unix_ms.max(updated_at_unix_ms);
                    last.limits.push(limit);
                }
                None => usage.push(ProviderUsage {
                    provider,
                    account_id,
                    updated_at_unix_ms,
                    limits: vec![limit],
                }),
            }
        }
        Ok(usage)
    }
}

fn store(
    connection: &Connection,
    provider: AgentChatProvider,
    account_id: &str,
    limit: &ProviderRateLimit,
) -> Result<(), LedgerError> {
    connection
        .execute(
            "INSERT OR REPLACE INTO provider_account_rate_limits (provider, account_id, limit_window, window_minutes, used_percent, resets_at, exhausted, updated_at_unix_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            params![
                provider_name(provider),
                account_id,
                limit.window,
                limit.window_minutes,
                limit.used_percent,
                limit.resets_at,
                limit.exhausted
            ],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn decode(row: &Row<'_>) -> rusqlite::Result<ProviderRateLimit> {
    Ok(ProviderRateLimit {
        window: row.get(0)?,
        window_minutes: row.get(1)?,
        used_percent: row.get(2)?,
        resets_at: row.get(3)?,
        exhausted: row.get(4)?,
    })
}

#[cfg(test)]
#[path = "provider_usage_tests.rs"]
mod tests;
