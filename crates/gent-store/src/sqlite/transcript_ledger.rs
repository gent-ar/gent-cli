//! `SQLite` implementation of bounded normalized transcript storage.

use gent_ports::{LedgerError, TranscriptLedger};
use gent_types::{
    AgentChatConversationId, ConversationMessage, INTERRUPTED_REPLY_EVENT_PREFIX,
    NormalizedTranscriptAppend, NormalizedTranscriptEvent, NormalizedTranscriptKind,
    NormalizedTranscriptPage,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::{SqliteLedger, queries::storage_error};

const MAX_PAGE_LIMIT: u16 = 100;

const INTERRUPTED_REPLY_BEFORE: &str = "
    WITH previous AS (
        SELECT p.message_id FROM conversation_message_ordinals current
        JOIN conversation_message_ordinals p ON p.conversation_id = current.conversation_id
        WHERE current.message_id = ?1 AND current.conversation_id = ?2 AND p.ordinal < current.ordinal
        ORDER BY p.ordinal DESC LIMIT 1
    ), reply AS (
        SELECT e.turn_id, e.cursor, e.event_id, e.text
        FROM agent_chat_transcript_events e
        WHERE e.turn_id = (
            SELECT m.turn_id FROM previous p JOIN conversation_messages m ON m.message_id = p.message_id
            WHERE m.run_id = ?3
        ) AND e.kind = 'assistantMessage' AND e.is_partial = 0
        ORDER BY e.cursor DESC LIMIT 1
    )
    SELECT event_id, text FROM reply r
    WHERE NOT EXISTS (
        SELECT 1 FROM agent_chat_transcript_events e WHERE e.turn_id = r.turn_id
          AND e.kind = 'assistantMessage' AND e.is_partial = 1 AND e.cursor > r.cursor
    )";

impl TranscriptLedger for SqliteLedger {
    fn append_normalized_transcript(
        &self,
        conversation_id: &AgentChatConversationId,
        append: &NormalizedTranscriptAppend,
    ) -> Result<NormalizedTranscriptEvent, LedgerError> {
        append_event(self, conversation_id, append)
    }

    fn normalized_transcript_page(
        &self,
        conversation_id: &AgentChatConversationId,
        after_cursor: u64,
        limit: u16,
    ) -> Result<NormalizedTranscriptPage, LedgerError> {
        page(self, conversation_id, after_cursor, limit)
    }

    fn interrupted_reply_before(
        &self,
        message: &ConversationMessage,
    ) -> Result<Option<String>, LedgerError> {
        let connection = self.lock()?;
        let reply = connection
            .prepare_cached(INTERRUPTED_REPLY_BEFORE)
            .map_err(storage_error)?
            .query_row(
                params![message.message_id, message.conversation_id, message.run_id],
                |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        Ok(reply
            .filter(|(event_id, _)| event_id.starts_with(INTERRUPTED_REPLY_EVENT_PREFIX))
            .map(|(_, text)| text))
    }
}

fn append_event(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    append: &NormalizedTranscriptAppend,
) -> Result<NormalizedTranscriptEvent, LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let event = append_in(&transaction, conversation_id, append)?;
    transaction.commit().map_err(storage_error)?;
    Ok(event)
}

pub(super) fn append_in(
    transaction: &Transaction<'_>,
    conversation_id: &AgentChatConversationId,
    append: &NormalizedTranscriptAppend,
) -> Result<NormalizedTranscriptEvent, LedgerError> {
    validate(conversation_id, append)?;
    if let Some(event) = find_by_event_id(transaction, &append.event_id)? {
        return retry_result(event, conversation_id, append);
    }
    require_hierarchy(transaction, conversation_id, append)?;
    let cursor = next_cursor(transaction, conversation_id)?;
    let recorded_at_unix_ms = transaction
        .query_row(
            "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial, recorded_at_unix_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, CAST(unixepoch('subsec') * 1000 AS INTEGER)) RETURNING recorded_at_unix_ms",
            params![conversation_id.0, cursor, append.event_id, append.turn_id, append.run_id, kind(append.kind), append.text, i64::from(append.is_partial)],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    event(cursor, append, recorded_at_unix_ms)
}

pub(super) fn page(
    ledger: &SqliteLedger,
    conversation_id: &AgentChatConversationId,
    after_cursor: u64,
    limit: u16,
) -> Result<NormalizedTranscriptPage, LedgerError> {
    if limit == 0 || limit > MAX_PAGE_LIMIT {
        return Err(LedgerError::Invariant(
            "transcript page limit is invalid".into(),
        ));
    }
    let connection = ledger.lock()?;
    if !conversation_exists(&connection, conversation_id)? {
        return Err(LedgerError::Rejected(
            gent_types::AgentChatRejection::ConversationNotFound,
        ));
    }
    let after = i64::try_from(after_cursor)
        .map_err(|_| LedgerError::Invariant("transcript cursor exceeds SQLite range".into()))?;
    let mut statement = connection
        .prepare(&format!("SELECT e.cursor, e.event_id, e.turn_id, e.run_id, e.kind, e.text, e.is_partial, e.origin_json, e.recorded_at_unix_ms FROM agent_chat_transcript_events e WHERE e.conversation_id = ?1 AND e.cursor > ?2 AND NOT ({}) ORDER BY e.cursor ASC LIMIT ?3", super::transcript_settlement::SUPERSEDED_PARTIAL))
        .map_err(storage_error)?;
    let rows = statement
        .query_map(
            params![conversation_id.0, after, i64::from(limit) + 1],
            decode_event,
        )
        .map_err(storage_error)?;
    let mut events = rows.collect::<Result<Vec<_>, _>>().map_err(storage_error)?;
    let mut has_next = events.len() > usize::from(limit);
    events.truncate(usize::from(limit));
    has_next |= super::page_budget::truncate(&mut events, |event| event.text.len());
    super::transcript_attachments::attach_to_events(&connection, &mut events)?;
    let next_after_cursor =
        has_next.then(|| events.last().map_or(after_cursor, |item| item.cursor));
    Ok(NormalizedTranscriptPage {
        conversation_id: conversation_id.0.clone(),
        events,
        next_after_cursor,
    })
}

fn validate(
    conversation_id: &AgentChatConversationId,
    append: &NormalizedTranscriptAppend,
) -> Result<(), LedgerError> {
    if conversation_id.0.trim().is_empty()
        || [&append.event_id, &append.turn_id, &append.run_id]
            .into_iter()
            .any(|value| value.trim().is_empty())
        || append.text.len() > gent_types::transcript_text_limit(append.kind)
        || append.text.contains('\0')
    {
        return Err(LedgerError::Invariant("transcript event is invalid".into()));
    }
    Ok(())
}

fn require_hierarchy(
    transaction: &Transaction<'_>,
    conversation_id: &AgentChatConversationId,
    append: &NormalizedTranscriptAppend,
) -> Result<(), LedgerError> {
    let exists = transaction
        .query_row(
            "SELECT 1 FROM turns t JOIN runs r ON r.run_id = t.run_id JOIN agent_chat_conversations c ON c.conversation_id = t.conversation_id WHERE t.conversation_id = ?1 AND t.turn_id = ?2 AND t.run_id = ?3 AND r.conversation_id = c.conversation_id",
            params![conversation_id.0, append.turn_id, append.run_id], |_| Ok(()),
        )
        .optional()
        .map_err(storage_error)?
        .is_some();
    if exists {
        Ok(())
    } else {
        Err(LedgerError::Invariant(
            "transcript event hierarchy is unknown".into(),
        ))
    }
}

fn conversation_exists(
    connection: &rusqlite::Connection,
    conversation_id: &AgentChatConversationId,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT 1 FROM agent_chat_conversations WHERE conversation_id = ?1",
            [&conversation_id.0],
            |_| Ok(()),
        )
        .optional()
        .map(|item| item.is_some())
        .map_err(storage_error)
}

fn next_cursor(
    transaction: &Transaction<'_>,
    conversation_id: &AgentChatConversationId,
) -> Result<i64, LedgerError> {
    transaction
        .query_row("SELECT COALESCE(MAX(cursor), 0) + 1 FROM agent_chat_transcript_events WHERE conversation_id = ?1", [&conversation_id.0], |row| row.get(0))
        .map_err(storage_error)
}

fn find_by_event_id(
    transaction: &Transaction<'_>,
    event_id: &str,
) -> Result<Option<(String, NormalizedTranscriptEvent)>, LedgerError> {
    transaction.query_row("SELECT conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial, origin_json, recorded_at_unix_ms FROM agent_chat_transcript_events WHERE event_id = ?1", [event_id], |row| Ok((row.get(0)?, decode_event_at(row, 1)?))).optional().map_err(storage_error)
}

fn retry_result(
    stored: (String, NormalizedTranscriptEvent),
    conversation_id: &AgentChatConversationId,
    append: &NormalizedTranscriptAppend,
) -> Result<NormalizedTranscriptEvent, LedgerError> {
    let (stored_conversation, event) = stored;
    if stored_conversation == conversation_id.0 && event.cursor > 0 && event_matches(&event, append)
    {
        Ok(event)
    } else {
        Err(LedgerError::Invariant(
            "transcript event retry conflicts with durable ownership".into(),
        ))
    }
}

fn event_matches(event: &NormalizedTranscriptEvent, append: &NormalizedTranscriptAppend) -> bool {
    event.event_id == append.event_id
        && event.turn_id == append.turn_id
        && event.run_id == append.run_id
        && event.kind == append.kind
        && event.text == append.text
        && event.is_partial == append.is_partial
}

fn event(
    cursor: i64,
    append: &NormalizedTranscriptAppend,
    recorded_at_unix_ms: u64,
) -> Result<NormalizedTranscriptEvent, LedgerError> {
    Ok(NormalizedTranscriptEvent {
        cursor: u64::try_from(cursor)
            .map_err(|_| LedgerError::Storage("transcript cursor is invalid".into()))?,
        event_id: append.event_id.clone(),
        turn_id: append.turn_id.clone(),
        run_id: append.run_id.clone(),
        kind: append.kind,
        text: append.text.clone(),
        is_partial: append.is_partial,
        failure_code: gent_types::AgentChatFailureCode::from_event_id(&append.event_id),
        resets_at: gent_types::AgentChatFailureCode::resets_at_from_event_id(&append.event_id),
        recorded_at_unix_ms: Some(recorded_at_unix_ms),
        origin: None,
        attachments: Vec::new(),
    })
}

pub(super) fn decode_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<NormalizedTranscriptEvent> {
    decode_event_at(row, 0)
}

fn decode_event_at(
    row: &rusqlite::Row<'_>,
    start: usize,
) -> rusqlite::Result<NormalizedTranscriptEvent> {
    let event_id: String = row.get(start + 1)?;
    Ok(NormalizedTranscriptEvent {
        cursor: row.get(start)?,
        failure_code: gent_types::AgentChatFailureCode::from_event_id(&event_id),
        resets_at: gent_types::AgentChatFailureCode::resets_at_from_event_id(&event_id),
        event_id,
        turn_id: row.get(start + 2)?,
        run_id: row.get(start + 3)?,
        kind: decode_kind(&row.get::<_, String>(start + 4)?).map_err(to_sql_error)?,
        text: row.get(start + 5)?,
        is_partial: row.get::<_, i64>(start + 6)? != 0,
        origin: crate::sqlite::goal_ledger::decode_origin(row.get(start + 7)?)?,
        recorded_at_unix_ms: row.get(start + 8)?,
        attachments: Vec::new(),
    })
}

pub(super) const fn kind(value: NormalizedTranscriptKind) -> &'static str {
    match value {
        NormalizedTranscriptKind::UserMessage => "userMessage",
        NormalizedTranscriptKind::AssistantMessage => "assistantMessage",
        NormalizedTranscriptKind::Thinking => "thinking",
        NormalizedTranscriptKind::ToolActivity => "toolActivity",
        NormalizedTranscriptKind::Notice => "notice",
        NormalizedTranscriptKind::Plan => "plan",
    }
}

fn decode_kind(value: &str) -> Result<NormalizedTranscriptKind, LedgerError> {
    match value {
        "userMessage" => Ok(NormalizedTranscriptKind::UserMessage),
        "assistantMessage" => Ok(NormalizedTranscriptKind::AssistantMessage),
        "thinking" => Ok(NormalizedTranscriptKind::Thinking),
        "toolActivity" => Ok(NormalizedTranscriptKind::ToolActivity),
        "notice" => Ok(NormalizedTranscriptKind::Notice),
        "plan" => Ok(NormalizedTranscriptKind::Plan),
        _ => Err(LedgerError::Storage("unknown transcript event kind".into())),
    }
}

fn to_sql_error(error: LedgerError) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}
