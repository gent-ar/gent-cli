use super::{has_table, has_tables};
use crate::sqlite::queries::storage_error;
use gent_ports::LedgerError;

pub(super) fn add(transaction: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    if !has_tables(
        transaction,
        &[
            "agent_chat_conversations",
            "agent_chat_projection_events",
            "agent_chat_prompt_dispatches",
            "agent_chat_steer_targets",
            "agent_chat_transcript_events",
            "archived_conversations",
            "conversation_activity_facts",
            "conversation_artifacts",
            "conversation_goals",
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
    if !has_table(transaction, "conversation_summary_points")?
        && has_table(transaction, "conversation_message_ordinals")?
    {
        transaction
            .execute_batch(include_str!("fresh_schema_conversation_summaries.sql"))
            .map_err(storage_error)?;
    }
    transaction
        .execute_batch(concat!(
            include_str!("fresh_schema_summary_states.sql"),
            include_str!("fresh_schema_carry_overs.sql"),
            include_str!("fresh_schema_goal_records.sql")
        ))
        .map_err(storage_error)
}
