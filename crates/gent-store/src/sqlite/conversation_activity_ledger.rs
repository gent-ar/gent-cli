use gent_core::{activity_scope, validate_conversation_activity_fact};
use gent_ports::{ConversationActivityLedger, LedgerError, MAX_CONVERSATION_ACTIVITY_PAGE_FACTS};
use gent_types::{ConversationActivityFact, ConversationActivityPage};
use rusqlite::{Connection, TransactionBehavior, params};

use super::SqliteLedger;
use super::cached_statements::{execute, first_row};
use super::conversations::conversation_id_for_run;
use super::hidden_turns::HiddenTurns;
use super::queries::{find_run, storage_error};

const UNLIMITED: i64 = -1;

impl ConversationActivityLedger for SqliteLedger {
    fn append_conversation_activity(
        &self,
        fact: &ConversationActivityFact,
    ) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        append(&transaction, fact)?;
        transaction.commit().map_err(storage_error)
    }

    fn read_conversation_activity_page(
        &self,
        conversation_id: &str,
        run_id: &str,
        after_cursor: u64,
        limit: usize,
    ) -> Result<ConversationActivityPage, LedgerError> {
        let connection = self.read()?;
        page(&connection, conversation_id, run_id, after_cursor, limit)
    }
}

pub(super) fn append(
    connection: &Connection,
    fact: &ConversationActivityFact,
) -> Result<(), LedgerError> {
    validate(connection, fact)?;
    let scope = activity_scope(fact);
    let payload = encode(fact)?;
    let existing = first_row(
        connection,
        "SELECT payload FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND cursor = ?3",
        params![scope.conversation_id, scope.run_id, scope.cursor],
        |row| row.get::<_, String>(0),
    )?;
    if let Some(existing) = existing {
        return (existing == payload).then_some(()).ok_or_else(|| {
            LedgerError::Invariant("activity cursor conflicts with an immutable fact".into())
        });
    }
    execute(
        connection,
        "INSERT INTO conversation_activity_facts (conversation_id, run_id, host_epoch, cursor, payload, recorded_at_unix_ms) VALUES (?1, ?2, ?3, ?4, ?5, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
        params![
            scope.conversation_id,
            scope.run_id,
            scope.host_epoch.0,
            scope.cursor,
            payload
        ],
    )?;
    if let ConversationActivityFact::Terminal { phase, .. } = fact {
        super::turn_terminal::record_published(connection, &scope.turn_id, phase)?;
    }
    if matches!(
        fact,
        ConversationActivityFact::Terminal { .. }
            | ConversationActivityFact::PromptCanceled { .. }
            | ConversationActivityFact::PromptWithdrawn { .. }
    ) {
        super::linked_conversation_state::report(
            connection,
            &scope.conversation_id,
            scope.host_epoch,
        )?;
    }
    Ok(())
}

fn validate(connection: &Connection, fact: &ConversationActivityFact) -> Result<(), LedgerError> {
    validate_conversation_activity_fact(fact).map_err(LedgerError::Invariant)?;
    let scope = activity_scope(fact);
    if find_run(connection, &scope.run_id)?.is_none() {
        return Err(LedgerError::Invariant("activity run does not exist".into()));
    }
    if conversation_id_for_run(connection, &scope.run_id)?.as_deref()
        != Some(&scope.conversation_id)
    {
        return Err(LedgerError::Invariant(
            "activity run must belong to its conversation".into(),
        ));
    }
    Ok(())
}

fn page(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    after_cursor: u64,
    limit: usize,
) -> Result<ConversationActivityPage, LedgerError> {
    if !(1..=MAX_CONVERSATION_ACTIVITY_PAGE_FACTS).contains(&limit) {
        return Err(LedgerError::Invariant(
            "activity page limit is out of bounds".into(),
        ));
    }
    let hidden = HiddenTurns::load(connection, conversation_id)?;
    let scanned = if hidden.is_empty() {
        i64::try_from(limit + 1).map_err(storage_error)?
    } else {
        UNLIMITED
    };
    let mut statement = connection
        .prepare(super::historical_tool_output::ACTIVITY_PAGE)
        .map_err(storage_error)?;
    let mut scanned_rows = statement
        .query(params![conversation_id, run_id, after_cursor, scanned])
        .map_err(storage_error)?;
    let mut rows = Vec::new();
    while rows.len() <= limit {
        let Some(row) = scanned_rows.next().map_err(storage_error)? else {
            break;
        };
        let payload = row.get::<_, String>(1).map_err(storage_error)?;
        if hidden.is_empty()
            || hidden.shows_fact(&serde_json::from_str(&payload).map_err(storage_error)?)
        {
            rows.push((
                payload,
                row.get::<_, Option<String>>(2).map_err(storage_error)?,
            ));
        }
    }
    let sources = rows
        .iter()
        .filter_map(|(_, source)| source.as_deref())
        .collect::<Vec<_>>();
    let mut historical = super::historical_tool_output::read_all(connection, &sources)?;
    let mut facts = rows
        .iter()
        .map(|(payload, source)| match source {
            Some(source) => historical
                .remove(source)
                .ok_or_else(|| LedgerError::Invariant("historical output source is absent".into())),
            None => decode(payload).map_err(storage_error),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let next_after_cursor = (facts.len() > limit)
        .then(|| {
            facts.pop();
            facts.last().map(|fact| activity_scope(fact).cursor)
        })
        .flatten();
    Ok(ConversationActivityPage {
        facts,
        next_after_cursor,
    })
}

fn decode(payload: &str) -> rusqlite::Result<ConversationActivityFact> {
    serde_json::from_str(payload).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn encode(fact: &ConversationActivityFact) -> Result<String, LedgerError> {
    serde_json::to_string(fact).map_err(storage_error)
}
