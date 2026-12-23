use gent_ports::LedgerError;
use rusqlite::Transaction;

use super::super::hidden_turns::visible_turn;
use super::super::queries::{host_ingress, storage_error};
use super::{SENT_BY_GENT, retire};

const LEFT_BY_V37: &str = concat!(
    " OR NOT ",
    visible_turn!("m.turn_id"),
    " OR removed.conversation_id IS NOT NULL
     FROM agent_chat_prompt_dispatches d
     JOIN conversation_messages m ON m.message_id = d.message_id
     JOIN turns t ON t.turn_id = m.turn_id
     JOIN agent_chat_steer_targets s ON s.message_id = d.message_id
     LEFT JOIN archived_conversations removed ON removed.conversation_id = m.conversation_id
     WHERE d.state IN ('launching', 'unprovable')
       AND t.phase NOT IN ('completed', 'interrupted', 'cancelled', 'failed')
       AND ((s.state = 'claimed' AND (removed.conversation_id IS NOT NULL OR NOT ",
    visible_turn!("m.turn_id"),
    ")) OR (s.state = 'rejected' AND EXISTS (
           SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = m.conversation_id
             AND json_extract(f.payload, '$.type') = 'promptSteerRejected'
             AND json_extract(f.payload, '$.reason') = 'deliveryUnprovable'
             AND json_extract(f.payload, '$.messageId') = d.message_id)))
       AND NOT EXISTS (
           SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = m.conversation_id
             AND json_extract(f.payload, '$.type') IN ('promptReleased', 'promptSteered', 'promptCanceled', 'promptWithdrawn')
             AND json_extract(f.payload, '$.messageId') = d.message_id)
     ORDER BY d.created_rowid"
);

pub(in crate::sqlite) fn settle(transaction: &Transaction<'_>) -> Result<(), LedgerError> {
    let epoch = host_ingress(transaction)?.epoch;
    let prompts = transaction
        .prepare(&format!("SELECT d.message_id, {SENT_BY_GENT}{LEFT_BY_V37}"))
        .map_err(storage_error)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(storage_error)?
        .collect::<Result<Vec<(String, bool)>, _>>()
        .map_err(storage_error)?;
    for (message_id, canceled) in prompts {
        retire(transaction, &message_id, epoch, canceled)?;
    }
    Ok(())
}
