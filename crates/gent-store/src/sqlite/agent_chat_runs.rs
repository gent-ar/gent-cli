use gent_ports::LedgerError;
use gent_types::{AgentChatRejection, AgentChatSelection, DEFAULT_PROVIDER_ACCOUNT_ID};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::queries::storage_error;
use super::reviewed_plan_values::{effort, mode, provider};

pub(super) struct SelectionColumns<'a> {
    pub(super) provider: &'a str,
    pub(super) model: &'a str,
    pub(super) effort: &'a str,
    pub(super) mode: &'a str,
}

impl<'a> From<&'a AgentChatSelection> for SelectionColumns<'a> {
    fn from(selection: &'a AgentChatSelection) -> Self {
        Self {
            provider: provider(selection.provider),
            model: &selection.model,
            effort: effort(selection.effort),
            mode: mode(selection.mode),
        }
    }
}

pub(super) struct NewRun<'a> {
    pub(super) run_id: &'a str,
    pub(super) conversation_id: &'a str,
    pub(super) parent_run_id: Option<&'a str>,
    pub(super) selection: SelectionColumns<'a>,
    pub(super) account_id: Option<&'a str>,
    pub(super) account_source: &'a str,
}

pub(super) fn insert(transaction: &Transaction<'_>, run: &NewRun<'_>) -> Result<(), LedgerError> {
    let selection = &run.selection;
    transaction
        .execute(
            "INSERT INTO runs (run_id, conversation_id, parent_run_id, provider) VALUES (?1, ?2, ?3, ?4)",
            params![run.run_id, run.conversation_id, run.parent_run_id, selection.provider],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO agent_chat_run_selections (run_id, provider, model, effort, mode) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run.run_id, selection.provider, selection.model, selection.effort, selection.mode],
        )
        .map_err(storage_error)?;
    let account = match run.account_id {
        Some(account_id) => requested(transaction, selection.provider, account_id)?,
        None => previous_or_default(transaction, run)?,
    };
    if let Some(account_id) = account {
        transaction
            .execute(
                "INSERT INTO agent_chat_run_accounts (run_id, account_id) VALUES (?1, ?2)",
                params![run.run_id, account_id],
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

fn requested(
    connection: &Connection,
    provider: &str,
    account_id: &str,
) -> Result<Option<String>, LedgerError> {
    if account_id == DEFAULT_PROVIDER_ACCOUNT_ID {
        return Ok(None);
    }
    match super::provider_accounts::find(connection, account_id)? {
        Some(found) if found.provider != provider => Err(LedgerError::Rejected(
            AgentChatRejection::ProviderAccountNotFound,
        )),
        Some(found) if found.removed => Err(LedgerError::Rejected(
            AgentChatRejection::ProviderAccountRemoved,
        )),
        Some(_) => Ok(Some(account_id.into())),
        None => Err(LedgerError::Rejected(
            AgentChatRejection::ProviderAccountNotFound,
        )),
    }
}

fn previous_or_default(
    connection: &Connection,
    run: &NewRun<'_>,
) -> Result<Option<String>, LedgerError> {
    let previous = connection
        .query_row(
            "SELECT a.account_id FROM runs r LEFT JOIN agent_chat_run_accounts a ON a.run_id = r.run_id
             WHERE r.conversation_id = ?1 AND r.provider = ?2 AND r.run_id <> ?3
             ORDER BY r.rowid DESC LIMIT 1",
            params![run.account_source, run.selection.provider, run.run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    previous.map_or_else(
        || super::provider_accounts::default_account(connection, run.selection.provider),
        Ok,
    )
}

pub(super) fn on_another_account(run: &str, running: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM runs own JOIN runs other ON other.provider = own.provider LEFT JOIN agent_chat_run_accounts own_account ON own_account.run_id = own.run_id LEFT JOIN agent_chat_run_accounts other_account ON other_account.run_id = other.run_id WHERE own.run_id = {run} AND other.run_id = {running} AND own_account.account_id IS NOT other_account.account_id)"
    )
}

pub(super) fn account(
    connection: &Connection,
    run_id: &str,
) -> Result<Option<String>, LedgerError> {
    connection
        .query_row(
            "SELECT account_id FROM agent_chat_run_accounts WHERE run_id = ?1",
            [run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}

pub(super) fn require_account(connection: &Connection, run_id: &str) -> Result<(), LedgerError> {
    let removed = account(connection, run_id)?
        .map(|account_id| super::provider_accounts::find(connection, &account_id))
        .transpose()?
        .flatten()
        .is_some_and(|account| account.removed);
    (!removed).then_some(()).ok_or(LedgerError::Rejected(
        AgentChatRejection::ProviderAccountRemoved,
    ))
}

pub(super) fn changes_account(
    connection: &Connection,
    run_id: &str,
    requested: Option<&str>,
) -> Result<bool, LedgerError> {
    let Some(requested) = requested else {
        return Ok(false);
    };
    let current = account(connection, run_id)?;
    Ok(current.as_deref().unwrap_or(DEFAULT_PROVIDER_ACCOUNT_ID) != requested)
}
