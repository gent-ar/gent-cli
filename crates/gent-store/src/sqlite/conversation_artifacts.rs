use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationId, AgentChatRejection, Command, ConversationArtifact,
    ConversationArtifactKind, ConversationArtifactStatus, HostEpoch, Receipt, ReceiptId,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::SqliteLedger;
use super::agent_chat_queue_commands::receipted;
use super::queries::storage_error;

#[path = "conversation_summary_ledger.rs"]
pub(super) mod summaries;

const CHOSEN_TITLE_PROVIDER: &str = "user";
const LABEL_TITLE_PROVIDER: &str = "gent";
const CHOSEN_TITLE_MODEL_VERSION: &str = "conversation-rename";

pub(super) fn create(
    ledger: &SqliteLedger,
    artifact: &ConversationArtifact,
) -> Result<(), LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    insert(&transaction, artifact)?;
    if matches!(artifact.status, ConversationArtifactStatus::Completed)
        && listed(&transaction, &artifact.conversation_id)?
    {
        super::agent_chat_projection_ledger::append_summary(
            &transaction,
            &artifact.conversation_id,
            &format!("artifact:{}", artifact.artifact_id),
        )?;
    }
    transaction.commit().map_err(storage_error)
}

fn listed(connection: &Connection, conversation_id: &str) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT 1 FROM agent_chat_conversations WHERE conversation_id = ?1",
            [conversation_id],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
        .map_err(storage_error)
}

pub(super) fn rename(
    ledger: &SqliteLedger,
    receipt_id: &ReceiptId,
    host_epoch: HostEpoch,
    conversation_id: &AgentChatConversationId,
    title: Option<&str>,
) -> Result<Receipt, LedgerError> {
    if receipt_id.0.trim().is_empty() || conversation_id.0.trim().is_empty() {
        return Err(LedgerError::Invariant(
            "conversation rename identity is invalid".into(),
        ));
    }
    let command = Command {
        receipt_id: receipt_id.clone(),
        idempotency_key: format!("agent-chat-rename-conversation:{}", receipt_id.0),
        host_epoch,
        kind: "agentChatRenameConversation".into(),
        payload: serde_json::json!({ "conversationId": conversation_id.0, "title": title }),
    };
    let conflict = LedgerError::Invariant(
        "conversation rename receipt is bound to another conversation or title".into(),
    );
    receipted(ledger, &command, conflict, |transaction| {
        if !listed(transaction, &conversation_id.0)? {
            return Err(LedgerError::Rejected(
                AgentChatRejection::ConversationNotFound,
            ));
        }
        let current = latest(
            transaction,
            &conversation_id.0,
            ConversationArtifactKind::Title,
        )?;
        let chosen = current.as_ref().is_some_and(|current| {
            current.provider == CHOSEN_TITLE_PROVIDER && current.status == "completed"
        });
        if title.is_none() && !chosen {
            return Ok(());
        }
        insert(
            transaction,
            &ConversationArtifact {
                artifact_id: format!("rename:{}", receipt_id.0),
                conversation_id: conversation_id.0.clone(),
                kind: ConversationArtifactKind::Title,
                source_turn_ids: Vec::new(),
                provider: CHOSEN_TITLE_PROVIDER.into(),
                model_version: CHOSEN_TITLE_MODEL_VERSION.into(),
                input_digest: format!("{:x}", Sha256::digest(title.unwrap_or_default())),
                status: if title.is_some() {
                    ConversationArtifactStatus::Completed
                } else {
                    ConversationArtifactStatus::Pending
                },
                text: title.map(str::to_owned),
                supersedes_artifact_id: current.map(|current| current.artifact_id),
            },
        )?;
        super::agent_chat_projection_ledger::append_summary(
            transaction,
            &conversation_id.0,
            &format!("rename:{}", receipt_id.0),
        )
    })
}

fn insert(connection: &Connection, artifact: &ConversationArtifact) -> Result<(), LedgerError> {
    validate(artifact)?;
    let conversation_exists = connection
        .query_row(
            "SELECT 1 FROM conversations WHERE conversation_id = ?1",
            [&artifact.conversation_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(storage_error)?
        .is_some();
    if !conversation_exists {
        return Err(LedgerError::Invariant(
            "artifact conversation does not exist".into(),
        ));
    }
    let current = latest(connection, &artifact.conversation_id, artifact.kind)?;
    if current.as_ref().map(|current| &current.artifact_id)
        != artifact.supersedes_artifact_id.as_ref()
    {
        return Err(LedgerError::Invariant(
            "an artifact must supersede the latest artifact of its kind in its conversation".into(),
        ));
    }
    let turns = serde_json::to_string(&artifact.source_turn_ids).map_err(storage_error)?;
    connection.execute(
        "INSERT INTO conversation_artifacts (artifact_id, conversation_id, kind, source_turn_ids, provider, model_version, input_digest, status, text, supersedes_artifact_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![artifact.artifact_id, artifact.conversation_id, kind(artifact.kind), turns, artifact.provider, artifact.model_version, artifact.input_digest, status(artifact.status), artifact.text, artifact.supersedes_artifact_id],
    ).map_err(storage_error)?;
    if let Some(previous) = &artifact.supersedes_artifact_id {
        connection
            .execute(
                "UPDATE conversation_artifacts SET status = 'superseded', text = NULL WHERE artifact_id = ?1",
                [previous],
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

struct Latest {
    artifact_id: String,
    status: String,
    provider: String,
    text: Option<String>,
}

fn latest(
    connection: &Connection,
    conversation_id: &str,
    artifact_kind: ConversationArtifactKind,
) -> Result<Option<Latest>, LedgerError> {
    connection
        .query_row(
            "SELECT artifact_id, status, provider, text FROM conversation_artifacts WHERE conversation_id = ?1 AND kind = ?2 ORDER BY rowid DESC LIMIT 1",
            params![conversation_id, kind(artifact_kind)],
            |row| {
                Ok(Latest {
                    artifact_id: row.get(0)?,
                    status: row.get(1)?,
                    provider: row.get(2)?,
                    text: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(storage_error)
}

pub(super) fn list(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<Vec<ConversationArtifact>, LedgerError> {
    let connection = ledger.read()?;
    let mut statement = connection.prepare("SELECT artifact_id, conversation_id, kind, source_turn_ids, provider, model_version, input_digest, status, text, supersedes_artifact_id FROM conversation_artifacts WHERE conversation_id = ?1 ORDER BY rowid").map_err(storage_error)?;
    statement
        .query_map([conversation_id], decode)
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)
}

fn validate(artifact: &ConversationArtifact) -> Result<(), LedgerError> {
    if artifact.artifact_id.is_empty()
        || artifact.provider.is_empty()
        || artifact.model_version.is_empty()
        || artifact.input_digest.is_empty()
    {
        return Err(LedgerError::Invariant(
            "artifact provenance must be complete".into(),
        ));
    }
    if matches!(artifact.status, ConversationArtifactStatus::Completed) != artifact.text.is_some() {
        return Err(LedgerError::Invariant(
            "completed artifact requires text and other states omit it".into(),
        ));
    }
    Ok(())
}

const fn kind(value: ConversationArtifactKind) -> &'static str {
    match value {
        ConversationArtifactKind::Title => "title",
        ConversationArtifactKind::Recap => "recap",
    }
}
const fn status(value: ConversationArtifactStatus) -> &'static str {
    match value {
        ConversationArtifactStatus::Pending => "pending",
        ConversationArtifactStatus::Completed => "completed",
        ConversationArtifactStatus::Failed => "failed",
        ConversationArtifactStatus::Superseded => "superseded",
    }
}
fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationArtifact> {
    let source_turn_ids = serde_json::from_str(&row.get::<_, String>(3)?)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(ConversationArtifact {
        artifact_id: row.get(0)?,
        conversation_id: row.get(1)?,
        kind: match row.get::<_, String>(2)?.as_str() {
            "title" => ConversationArtifactKind::Title,
            "recap" => ConversationArtifactKind::Recap,
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
        source_turn_ids,
        provider: row.get(4)?,
        model_version: row.get(5)?,
        input_digest: row.get(6)?,
        status: match row.get::<_, String>(7)?.as_str() {
            "pending" => ConversationArtifactStatus::Pending,
            "completed" => ConversationArtifactStatus::Completed,
            "failed" => ConversationArtifactStatus::Failed,
            "superseded" => ConversationArtifactStatus::Superseded,
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
        text: row.get(8)?,
        supersedes_artifact_id: row.get(9)?,
    })
}

#[cfg(test)]
#[path = "conversation_artifacts_tests.rs"]
mod tests;
