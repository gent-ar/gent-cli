use super::{has_table, has_tables};
use crate::sqlite::queries::storage_error;
use gent_ports::LedgerError;
use rusqlite::{Connection, OptionalExtension};

pub(super) fn has_column(
    connection: &Connection,
    table: &str,
    column: &str,
) -> Result<bool, LedgerError> {
    connection
        .query_row(
            "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2 LIMIT 1",
            [table, column],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
        .map_err(storage_error)
}

pub(super) fn add_liveness(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if has_table(transaction, "turns")? && !has_column(transaction, "turns", "host_epoch")? {
        transaction
            .execute("ALTER TABLE turns ADD COLUMN host_epoch INTEGER", [])
            .map_err(storage_error)?;
    }
    if !has_tables(transaction, &["host_state", "events"])?
        || has_column(transaction, "host_state", "epoch_floor")?
    {
        return Ok(());
    }
    transaction
        .execute_batch(
            "ALTER TABLE host_state ADD COLUMN epoch_floor INTEGER NOT NULL DEFAULT 0;
             UPDATE host_state SET epoch_floor = (SELECT COALESCE(MAX(cursor), 0) FROM events);",
        )
        .map_err(storage_error)
}

pub(super) fn add_stream_fragment_purge(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), LedgerError> {
    if !has_tables(
        transaction,
        &[
            "events",
            "agent_chat_transcript_events",
            "agent_chat_projection_events",
        ],
    )? {
        return Ok(());
    }
    transaction
        .execute_batch(concat!(
            include_str!("fresh_schema_stream_fragments.sql"),
            "INSERT OR IGNORE INTO stream_fragment_purge (singleton, events_after, events_through, transcripts_after, transcripts_through)
             VALUES (1, 0, (SELECT COALESCE(MAX(cursor), 0) FROM events), 0, (SELECT COALESCE(MAX(rowid), 0) FROM agent_chat_transcript_events));"
        ))
        .map_err(storage_error)
}

pub(super) fn add_conversation_containment(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), LedgerError> {
    if !has_table(transaction, "agent_chat_conversation_configs")?
        || has_column(
            transaction,
            "agent_chat_conversation_configs",
            "containment",
        )?
    {
        return Ok(());
    }
    transaction
        .execute(
            "ALTER TABLE agent_chat_conversation_configs ADD COLUMN containment TEXT NOT NULL DEFAULT 'unsandboxed' CHECK (containment IN ('unsandboxed', 'sandboxed'))",
            [],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn add_policy_command_grants(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if !has_table(transaction, "policies")?
        || has_column(transaction, "policies", "allowed_commands")?
    {
        return Ok(());
    }
    transaction
        .execute(
            "ALTER TABLE policies ADD COLUMN allowed_commands TEXT NOT NULL DEFAULT '[]'",
            [],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn add_side_question_failure_code(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), LedgerError> {
    if !has_table(transaction, "agent_chat_side_questions")?
        || has_column(transaction, "agent_chat_side_questions", "failure_code")?
    {
        return Ok(());
    }
    transaction
        .execute_batch(
            "ALTER TABLE agent_chat_side_questions ADD COLUMN failure_code TEXT CHECK (failure_code IN ('providerBusy', 'providerUnavailable', 'providerFailed'));
             UPDATE agent_chat_side_questions SET failure_code = 'providerFailed' WHERE status = 'failed';",
        )
        .map_err(storage_error)
}

fn add_transcript_recorded_at(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if !has_tables(
        transaction,
        &[
            "agent_chat_transcript_events",
            "agent_chat_projection_events",
        ],
    )? {
        return Ok(());
    }
    if !has_column(
        transaction,
        "agent_chat_transcript_events",
        "recorded_at_unix_ms",
    )? {
        transaction
            .execute(
                "ALTER TABLE agent_chat_transcript_events ADD COLUMN recorded_at_unix_ms INTEGER",
                [],
            )
            .map_err(storage_error)?;
    }
    transaction
        .execute_batch(include_str!("fresh_schema_transcript_projection.sql"))
        .map_err(storage_error)
}

pub(super) fn ensure_status_indexes(
    transaction: rusqlite::Transaction<'_>,
) -> Result<(), LedgerError> {
    add_current_tables(&transaction)?;
    transaction.commit().map_err(storage_error)
}

pub(super) fn finish_upgrade(
    transaction: rusqlite::Transaction<'_>,
    identity: &str,
) -> Result<(), LedgerError> {
    add_current_tables(&transaction)?;
    transaction
        .execute(
            "UPDATE gent_schema SET identity = ?1 WHERE singleton = 1",
            [identity],
        )
        .map_err(storage_error)?;
    if has_tables(
        &transaction,
        &["host_state", "turns", "conversation_activity_facts"],
    )? {
        crate::sqlite::agent_chat_stop::unconfirmed::settle(&transaction)?;
    }
    transaction.commit().map_err(storage_error)
}

fn add_current_tables(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    add_status_indexes(transaction)?;
    add_turn_checkpoints(transaction)?;
    transaction
        .execute_batch(concat!(
            include_str!("fresh_schema_conversation_worktrees.sql"),
            include_str!("fresh_schema_conversation_wakes.sql"),
            include_str!("fresh_schema_task_facts.sql"),
            include_str!("fresh_schema_restored_turns.sql"),
            include_str!("fresh_schema_file_edits.sql"),
            include_str!("fresh_schema_edited_files.sql"),
            include_str!("fresh_schema_provider_accounts.sql"),
            include_str!("fresh_schema_temporary_conversations.sql")
        ))
        .map_err(storage_error)?;
    add_conversation_states(transaction)
}

fn add_conversation_states(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if !has_tables(
        transaction,
        &[
            "agent_chat_conversations",
            "agent_chat_projection_events",
            "agent_chat_prompt_dispatches",
            "agent_chat_steer_targets",
            "agent_chat_transcript_events",
            "conversation_activity_facts",
            "pending_provider_permissions",
            "turns",
        ],
    )? {
        return Ok(());
    }
    if !has_table(transaction, "agent_chat_conversation_states")? {
        transaction
            .execute_batch(include_str!("fresh_schema_conversation_states.sql"))
            .map_err(storage_error)?;
    }
    transaction
        .execute_batch(include_str!("fresh_schema_summary_states.sql"))
        .map_err(storage_error)
}

fn add_turn_checkpoints(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if !has_table(transaction, "agent_chat_file_checkpoints")? {
        return Ok(());
    }
    for (column, step) in [
        (
            "commit_oid",
            include_str!("fresh_schema_turn_checkpoints.sql"),
        ),
        (
            "before_restore",
            include_str!("fresh_schema_restore_checkpoints.sql"),
        ),
        (
            "edit_position",
            "ALTER TABLE agent_chat_file_checkpoints ADD COLUMN edit_position INTEGER;",
        ),
        (
            "event_position",
            "ALTER TABLE agent_chat_file_checkpoints ADD COLUMN event_position INTEGER;",
        ),
    ] {
        if !has_column(transaction, "agent_chat_file_checkpoints", column)? {
            transaction.execute_batch(step).map_err(storage_error)?;
        }
    }
    Ok(())
}

fn add_status_indexes(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if has_tables(
        transaction,
        &["run_lifecycle_facts", "conversation_activity_facts"],
    )? {
        if !has_column(
            transaction,
            "conversation_activity_facts",
            "recorded_at_unix_ms",
        )? {
            transaction
                .execute(
                    "ALTER TABLE conversation_activity_facts ADD COLUMN recorded_at_unix_ms INTEGER",
                    [],
                )
                .map_err(storage_error)?;
        }
        transaction
            .execute_batch(include_str!("fresh_schema_lifecycle_status.sql"))
            .map_err(storage_error)?;
    }
    Ok(())
}

pub(super) fn reapply_idempotent_schema(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), LedgerError> {
    add_policy_command_grants(transaction)?;
    add_side_question_failure_code(transaction)?;
    add_transcript_recorded_at(transaction)?;
    transaction
        .execute_batch(include_str!("fresh_schema_archive.sql"))
        .map_err(storage_error)?;
    add_status_indexes(transaction)?;
    if !has_tables(
        transaction,
        &[
            "events",
            "agent_chat_conversations",
            "agent_chat_projection_events",
            "turns",
        ],
    )? {
        return Ok(());
    }
    transaction
        .execute_batch(concat!(
            include_str!("fresh_schema_permission_projection.sql"),
            include_str!("fresh_schema_turn_boundaries.sql")
        ))
        .map_err(storage_error)?;
    if has_table(transaction, "conversation_activity_facts")? {
        transaction
            .execute_batch(include_str!("fresh_schema_permission_outcome_backfill.sql"))
            .map_err(storage_error)?;
    }
    Ok(())
}
