use gent_ports::LedgerError;
use gent_types::{Command, Event, HostEpoch, ProviderPromptProvisionCommandBinding, ReceiptId};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::sqlite::queries::{command_fingerprint, storage_error};

const INTERRUPTED: &str = "SELECT r.receipt_id, r.idempotency_key, r.host_epoch, r.payload_digest, e.payload FROM events e JOIN receipts r ON r.receipt_id = e.receipt_id AND r.host_epoch = e.host_epoch WHERE e.kind = 'privatePromptProvisionAccepted' AND r.kind = 'providerPromptProvision' AND r.status = 'accepted' AND r.host_epoch < ?1";

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InterruptedInstall<'a> {
    original_command: &'a Command,
    original_command_fingerprint: &'a str,
    recovery_host_epoch: HostEpoch,
}

pub(super) fn reopen_interrupted(
    transaction: &Transaction<'_>,
    epoch: HostEpoch,
) -> Result<(), LedgerError> {
    let candidates = {
        let mut statement = transaction.prepare(INTERRUPTED).map_err(storage_error)?;
        let rows = statement
            .query_map([epoch.0], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .map_err(storage_error)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage_error)?
    };
    for (receipt, key, original_epoch, fingerprint, encoded) in candidates {
        let Ok(binding) = serde_json::from_str::<ProviderPromptProvisionCommandBinding>(&encoded)
        else {
            continue;
        };
        if !binding.is_valid()
            || !binding.prompt.consent_granted
            || binding.prompt.reviewed_plan_digest != binding.expected_reviewed_plan_digest
        {
            continue;
        }
        let payload = serde_json::to_value(&binding).map_err(storage_error)?;
        if serde_json::from_str::<serde_json::Value>(&encoded)
            .ok()
            .as_ref()
            != Some(&payload)
        {
            continue;
        }
        let command = Command {
            receipt_id: ReceiptId(receipt),
            idempotency_key: key,
            host_epoch: HostEpoch(original_epoch),
            kind: "providerPromptProvision".into(),
            payload,
        };
        if fingerprint.is_empty() || fingerprint != command_fingerprint(&command)? {
            continue;
        }
        let Some(message) = installing_message(transaction, &binding)? else {
            continue;
        };
        transaction
            .execute(
                "UPDATE receipts SET status = 'unprovable' WHERE idempotency_key = ?1 AND status = 'accepted'",
                [&command.idempotency_key],
            )
            .map_err(storage_error)?;
        crate::sqlite::queries::append_event(
            transaction,
            &Event {
                cursor: 0,
                event_id: format!(
                    "{}:prompt-provision:recovered:{}",
                    command.receipt_id.0, epoch.0
                ),
                receipt_id: command.receipt_id.clone(),
                host_epoch: epoch,
                kind: "privatePromptProvisionRecovered".into(),
                payload: serde_json::to_value(InterruptedInstall {
                    original_command: &command,
                    original_command_fingerprint: &fingerprint,
                    recovery_host_epoch: epoch,
                })
                .map_err(storage_error)?,
            },
        )?;
        transaction
            .execute(
                "UPDATE agent_chat_prompt_dispatches SET state = 'awaiting_readiness' WHERE message_id = ?1",
                [message],
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

fn installing_message(
    transaction: &Transaction<'_>,
    binding: &ProviderPromptProvisionCommandBinding,
) -> Result<Option<String>, LedgerError> {
    transaction
        .query_row(
            "SELECT m.message_id FROM receipts r
           JOIN agent_chat_prompt_receipts p ON p.idempotency_key = r.idempotency_key
           JOIN conversation_messages m ON m.message_id = p.message_id
            AND p.run_id = m.run_id AND p.turn_id = m.turn_id AND p.conversation_id = m.conversation_id
           JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id
           JOIN turns t ON t.turn_id = p.turn_id AND t.run_id = p.run_id
           JOIN agent_chat_run_selections s ON s.run_id = p.run_id
           WHERE r.receipt_id = ?1 AND r.status = 'settled' AND p.conversation_id = ?2
            AND p.run_id = ?3 AND s.provider = ?4 AND d.state = 'provisioning'
            AND d.coordinator_id IS NULL AND d.host_epoch IS NULL
            AND t.phase = 'active' AND p.disposition IN ('send', 'queue')
            AND NOT EXISTS(SELECT 1 FROM agent_chat_steer_targets target WHERE target.message_id = m.message_id)",
            params![
                binding.prompt.prompt_receipt_id.0,
                binding.prompt.conversation_id.0,
                binding.prompt.run_id.0,
                binding.prompt.provider
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}
