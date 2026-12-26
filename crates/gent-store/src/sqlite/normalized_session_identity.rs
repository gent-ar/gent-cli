use gent_ports::LedgerError;
use gent_types::{NormalizedProviderEvent, NormalizedSessionBatch};

use super::super::normalized_session_activity;

pub(super) fn validate(batch: &NormalizedSessionBatch) -> Result<(), LedgerError> {
    if [
        &batch.coordinator_id,
        &batch.conversation_id,
        &batch.run_id,
        &batch.turn_id,
        &batch.lifecycle_event_id,
    ]
    .iter()
    .any(|value| value.trim().is_empty())
        || batch.host_epoch.0 == 0
        || (batch.activity_event_id.is_some() != batch.activity.is_some())
    {
        return Err(LedgerError::Invariant(
            "normalized session batch identity is invalid".into(),
        ));
    }
    if let Some(transcript) = &batch.transcript {
        if transcript.event_id.trim().is_empty()
            || transcript.turn_id != batch.turn_id
            || transcript.run_id != batch.run_id
            || transcript.text.contains('\0')
            || transcript.text.len() > gent_types::MAX_TRANSCRIPT_TEXT_BYTES
        {
            return Err(LedgerError::Invariant(
                "normalized session transcript does not match its batch".into(),
            ));
        }
    }
    if let Some(activity) = &batch.activity {
        let scope = normalized_session_activity::scope(activity);
        if scope.conversation_id != batch.conversation_id
            || scope.run_id != batch.run_id
            || scope.turn_id != batch.turn_id
            || scope.host_epoch != batch.host_epoch
            || scope.cursor != 0
        {
            return Err(LedgerError::Invariant(
                "normalized session activity does not match its batch".into(),
            ));
        }
    }
    if let gent_types::NormalizedSessionLifecycle::Event {
        event:
            NormalizedProviderEvent::TurnStarted { turn_id }
            | NormalizedProviderEvent::TurnEnded { turn_id },
    } = &batch.lifecycle
    {
        if turn_id != &batch.turn_id {
            return Err(LedgerError::Invariant(
                "normalized session lifecycle turn does not match its batch".into(),
            ));
        }
    }
    Ok(())
}
