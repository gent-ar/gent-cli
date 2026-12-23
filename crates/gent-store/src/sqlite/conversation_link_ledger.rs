use gent_core::activity_scope;
use gent_ports::{ConversationLinkLedger, LedgerError};
use gent_types::{
    ConversationActivityFact, ConversationLink, ConversationThreadState, Event, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::queries::{append_event, find_event, storage_error};
use super::tool_settlement::Placement;
use super::{SqliteLedger, conversation_activity_ledger};

const COLUMNS: &str = "SELECT parent_conversation_id, child_conversation_id, label, created_run_id, created_turn_id, created_at_unix_seconds FROM agent_chat_conversation_links";

impl ConversationLinkLedger for SqliteLedger {
    fn record_conversation_link(
        &self,
        link: &ConversationLink,
        facts: &[ConversationActivityFact],
        request_identity: &str,
    ) -> Result<(), LedgerError> {
        validate(link)?;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if let Some(existing) = read_parent(&transaction, &link.child_conversation_id)? {
            if existing.parent_conversation_id != link.parent_conversation_id {
                return Err(LedgerError::Invariant(
                    "conversation already belongs to another parent".into(),
                ));
            }
        } else {
            transaction
                .execute(
                    "INSERT INTO agent_chat_conversation_links (child_conversation_id, parent_conversation_id, label, created_run_id, created_turn_id, created_at_unix_seconds) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        link.child_conversation_id,
                        link.parent_conversation_id,
                        link.label,
                        link.created_run_id,
                        link.created_turn_id,
                        link.created_at_unix_seconds,
                    ],
                )
                .map_err(storage_error)?;
            inherit_restrictions(&transaction, link)?;
        }
        for (ordinal, fact) in facts.iter().enumerate() {
            publish(
                &transaction,
                fact,
                &format!("{request_identity}:{ordinal}"),
                Placement::InTurn,
            )?;
        }
        transaction.commit().map_err(storage_error)
    }

    fn append_conversation_orchestration_fact(
        &self,
        fact: &ConversationActivityFact,
        request_identity: &str,
    ) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        publish(&transaction, fact, request_identity, Placement::InTurn)?;
        transaction.commit().map_err(storage_error)
    }

    fn read_conversation_thread_state(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationThreadState>, LedgerError> {
        thread_state(&*self.read()?, conversation_id)
    }

    fn read_conversation_parent(
        &self,
        child_conversation_id: &str,
    ) -> Result<Option<ConversationLink>, LedgerError> {
        read_parent(&*self.read()?, child_conversation_id)
    }

    fn conversation_projection_head(&self) -> Result<u64, LedgerError> {
        self.read()?
            .query_row(
                "SELECT COALESCE(MAX(cursor), 0) FROM agent_chat_projection_events",
                [],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    fn conversation_halted_since(
        &self,
        conversation_id: &str,
        cursor: u64,
    ) -> Result<bool, LedgerError> {
        self.read()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_chat_projection_events INDEXED BY agent_chat_projection_events_by_activity_type WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') IN ('interruptRequested', 'terminal') AND coalesce(json_extract(payload, '$.activity.phase'), '') <> 'ready' AND cursor > ?2)",
                params![conversation_id, cursor],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    fn read_conversation_children(
        &self,
        parent_conversation_id: &str,
    ) -> Result<Vec<ConversationLink>, LedgerError> {
        let connection = self.read()?;
        let mut statement = connection
            .prepare(&format!(
                "{COLUMNS} WHERE parent_conversation_id = ?1 ORDER BY created_at_unix_seconds ASC, child_conversation_id ASC LIMIT 256"
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map([parent_conversation_id], decode)
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)
    }
}

fn validate(link: &ConversationLink) -> Result<(), LedgerError> {
    if [
        &link.parent_conversation_id,
        &link.child_conversation_id,
        &link.label,
        &link.created_run_id,
        &link.created_turn_id,
    ]
    .into_iter()
    .any(|value| value.trim().is_empty())
        || link.parent_conversation_id == link.child_conversation_id
    {
        return Err(LedgerError::Invariant(
            "a conversation link needs distinct nonempty identities and a label".into(),
        ));
    }
    Ok(())
}

pub(super) fn publish(
    transaction: &Connection,
    fact: &ConversationActivityFact,
    request_identity: &str,
    placement: Placement,
) -> Result<(), LedgerError> {
    let scope = activity_scope(fact);
    let identity = format!("conversation-link:{request_identity}");
    if find_event(transaction, &identity)?.is_some() {
        return Ok(());
    }
    let payload = |fact: &ConversationActivityFact| {
        let scope = activity_scope(fact);
        match placement {
            Placement::InTurn => serde_json::json!({
                "conversationId": scope.conversation_id,
                "runId": scope.run_id,
                "turnId": scope.turn_id,
                "activity": fact,
            }),
            Placement::OutsideTurnWindow => serde_json::json!({
                "conversationId": scope.conversation_id,
                "runId": scope.run_id,
                "activity": fact,
            }),
        }
    };
    let event = append_event(
        transaction,
        &Event {
            cursor: 0,
            event_id: identity.clone(),
            receipt_id: ReceiptId(identity),
            host_epoch: scope.host_epoch,
            kind: "agentChatConversationLinkActivity".into(),
            payload: payload(fact),
        },
    )?;
    let assigned = gent_core::with_activity_cursor(fact.clone(), event.cursor);
    conversation_activity_ledger::append(transaction, &assigned)?;
    transaction
        .execute(
            "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES (?1, ?2, 'activity', ?3)",
            params![
                scope.conversation_id,
                format!("activity:{}", event.event_id),
                payload(&assigned).to_string(),
            ],
        )
        .map_err(storage_error)?;
    Ok(())
}

pub(super) fn thread_state(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<ConversationThreadState>, LedgerError> {
    let Some((root_run_id, workspace_id, updated_at_unix_ms)) = connection
        .query_row(
            "SELECT root_run_id, workspace_id, updated_at_unix_ms FROM agent_chat_conversations WHERE conversation_id = ?1",
            [conversation_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, u64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    let latest = connection
        .query_row(
            &format!(
                "SELECT t.turn_id, t.run_id, {} FROM turns t WHERE t.conversation_id = ?1 ORDER BY t.rowid DESC LIMIT 1",
                super::liveness::turn_phase("t")
            ),
            [conversation_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    super::conversations::decode_phase(&row.get::<_, String>(2)?)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let last_assistant_text =
        super::transcript_settlement::last_assistant_text(connection, conversation_id)?;
    Ok(Some(ConversationThreadState {
        conversation_id: conversation_id.to_owned(),
        run_id: latest
            .as_ref()
            .map_or(root_run_id, |(_, run_id, _)| run_id.clone()),
        title: super::agent_chat_read_ledger::metadata(connection, conversation_id, "title")?,
        turn_id: latest.as_ref().map(|(turn_id, _, _)| turn_id.clone()),
        workspace_id,
        phase: latest.map(|(_, _, phase)| phase),
        last_assistant_text,
        last_activity_unix_seconds: updated_at_unix_ms / 1000,
        worktree: super::agent_chat_read_ledger::worktree(connection, conversation_id)?,
    }))
}

fn read_parent(
    connection: &Connection,
    child_conversation_id: &str,
) -> Result<Option<ConversationLink>, LedgerError> {
    connection
        .query_row(
            &format!("{COLUMNS} WHERE child_conversation_id = ?1"),
            [child_conversation_id],
            decode,
        )
        .optional()
        .map_err(storage_error)
}

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationLink> {
    Ok(ConversationLink {
        parent_conversation_id: row.get(0)?,
        child_conversation_id: row.get(1)?,
        label: row.get(2)?,
        created_run_id: row.get(3)?,
        created_turn_id: row.get(4)?,
        created_at_unix_seconds: row.get(5)?,
    })
}

fn inherit_restrictions(
    transaction: &rusqlite::Transaction<'_>,
    link: &ConversationLink,
) -> Result<(), LedgerError> {
    let inherited = transaction
        .execute(
            "INSERT INTO agent_chat_conversation_configs (conversation_id, revision, containment, disallowed_tools) SELECT ?1, (SELECT COALESCE(MAX(revision), 0) + 1 FROM agent_chat_conversation_configs WHERE conversation_id = ?1), containment, disallowed_tools FROM (SELECT containment, disallowed_tools FROM agent_chat_conversation_configs WHERE conversation_id = ?2 ORDER BY revision DESC LIMIT 1) WHERE containment = 'sandboxed' OR disallowed_tools <> '[]'",
            params![link.child_conversation_id, link.parent_conversation_id],
        )
        .map_err(storage_error)?;
    if inherited == 0 {
        return Ok(());
    }
    super::agent_chat_projection_ledger::append_summary(
        transaction,
        &link.child_conversation_id,
        &format!("config:{}:inherited", link.child_conversation_id),
    )
}
