//! Common durable recording of one already-normalized Claude or Codex wire fact.
//!
//! This adapter creates one daemon-owned atomic ledger batch before a future session supervisor
//! may publish a delta. It accepts no raw provider output or provider-native session identity.

use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{Ledger, NormalizedSessionBatchLedger};
use gent_runtime::RuntimeError;
use gent_types::{
    HostEpoch, NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend,
};

use super::PublicDriversRuntime;

#[path = "session_mapping.rs"]
mod mapping;

pub(crate) use mapping::{activity_for_lifecycle, transcript_content, transcript_event_id};

pub(crate) fn recorded_wire_fact(
    noticed: &mut std::collections::BTreeSet<String>,
    turn_id: &str,
    fact: &PublicWireFact,
) -> Option<PublicWireFact> {
    use gent_drivers::public_protocol::PublicCompactionObservation as Observation;
    let classification = match fact {
        PublicWireFact::Compaction(Observation::Started) => return None,
        PublicWireFact::Compaction(Observation::Completed) => {
            gent_types::PROVIDER_CONTEXT_COMPACTED_DIAGNOSTIC
        }
        PublicWireFact::Compaction(Observation::Failed { .. }) => {
            gent_types::PROVIDER_CONTEXT_COMPACTION_FAILED_DIAGNOSTIC
        }
        fact => return Some(fact.clone()),
    };
    noticed
        .insert(format!("{turn_id}\u{0}{classification}"))
        .then(|| {
            PublicWireFact::Event(NormalizedProviderEvent::TransportDiagnostic {
                classification: classification.into(),
            })
        })
}
use mapping::{activity, terminal};

/// Daemon-owned identities and a provider-normalized fact for one durable recording batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NormalizedSessionFact {
    pub(crate) run_id: String,
    pub(crate) conversation_id: String,
    pub(crate) turn_id: String,
    pub(crate) host_epoch: HostEpoch,
    pub(crate) lifecycle_event_id: String,
    pub(crate) transcript_event_id: String,
    pub(crate) activity_event_id: String,
    pub(crate) fact: PublicWireFact,
}

/// Cursors allocated by the durable parts of one normalized session recording.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NormalizedSessionRecord {
    pub(crate) lifecycle_cursor: Option<u64>,
    pub(crate) transcript_cursor: Option<u64>,
    pub(crate) activity_cursor: Option<u64>,
    pub(crate) terminal_signal: bool,
}

impl<L, D, R> PublicDriversRuntime<L, D, R>
where
    L: Clone
        + Ledger
        + gent_ports::RunLifecycleFactLedger
        + gent_ports::ConversationActivityLedger
        + gent_ports::TranscriptLedger
        + gent_ports::AgentChatPromptDispatchLedger
        + NormalizedSessionBatchLedger,
    D: gent_ports::PublicProviderRunner + Clone,
    R: gent_ports::PublicProviderResolver,
{
    /// Atomically persists lifecycle, transcript, and activity records for a normalized provider fact.
    ///
    /// It intentionally does not settle a prompt: the lifecycle owner must observe a terminal
    /// signal and prove its process/session is drained before calling the existing settlement API.
    pub(crate) fn record_normalized_session(
        &self,
        coordinator_id: &str,
        input: &NormalizedSessionFact,
    ) -> Result<NormalizedSessionRecord, RuntimeError> {
        validate(input)?;
        let record = self
            .ledger
            .append_normalized_session_batch(&batch(coordinator_id, input)?)?;
        Ok(NormalizedSessionRecord {
            lifecycle_cursor: record.lifecycle_cursor,
            transcript_cursor: record.transcript_cursor,
            activity_cursor: record.activity_cursor,
            terminal_signal: terminal(&input.fact),
        })
    }
}

fn batch(
    coordinator_id: &str,
    input: &NormalizedSessionFact,
) -> Result<NormalizedSessionBatch, RuntimeError> {
    let lifecycle = match &input.fact {
        PublicWireFact::Event(NormalizedProviderEvent::TurnStarted { .. }) => {
            NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::TurnStarted {
                    turn_id: input.turn_id.clone(),
                },
            }
        }
        PublicWireFact::Event(NormalizedProviderEvent::TurnEnded { .. }) => {
            NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::TurnEnded {
                    turn_id: input.turn_id.clone(),
                },
            }
        }
        PublicWireFact::Event(event) => NormalizedSessionLifecycle::Event {
            event: event.clone().bounded(),
        },
        PublicWireFact::Lifecycle(signal) => NormalizedSessionLifecycle::Signal {
            signal: signal.clone(),
        },
        PublicWireFact::SessionStarted { .. } => {
            return Err(invariant(
                "provider session binding must precede normalized session recording",
            ));
        }
        PublicWireFact::Compaction(_) => {
            return Err(invariant(
                "compaction requires its dedicated private ingress",
            ));
        }
        PublicWireFact::RateLimit(_) => {
            return Err(invariant(
                "a rate limit belongs to its provider, not a turn",
            ));
        }
    };
    let transcript = transcript_content(&input.fact).map(|(kind, text, is_partial)| {
        NormalizedTranscriptAppend {
            event_id: transcript_event_id(&input.fact, &input.transcript_event_id),
            run_id: input.run_id.clone(),
            turn_id: input.turn_id.clone(),
            kind,
            text: gent_types::bounded_text(&text, gent_types::MAX_TRANSCRIPT_TEXT_BYTES)
                .into_owned(),
            is_partial,
        }
    });
    let activity = activity(input);
    Ok(NormalizedSessionBatch {
        coordinator_id: coordinator_id.into(),
        conversation_id: input.conversation_id.clone(),
        run_id: input.run_id.clone(),
        turn_id: input.turn_id.clone(),
        host_epoch: input.host_epoch,
        lifecycle_event_id: input.lifecycle_event_id.clone(),
        lifecycle,
        transcript,
        activity_event_id: activity.as_ref().map(|_| input.activity_event_id.clone()),
        activity,
    })
}

fn validate(input: &NormalizedSessionFact) -> Result<(), RuntimeError> {
    if [
        &input.run_id,
        &input.conversation_id,
        &input.turn_id,
        &input.lifecycle_event_id,
        &input.transcript_event_id,
        &input.activity_event_id,
    ]
    .iter()
    .any(|value| value.trim().is_empty())
    {
        return Err(invariant(
            "normalized session recording identity is required",
        ));
    }
    if matches!(input.fact, PublicWireFact::Compaction(_)) {
        return Err(invariant(
            "compaction requires its dedicated private ingress",
        ));
    }
    Ok(())
}

fn invariant(message: &str) -> RuntimeError {
    RuntimeError::Ledger(gent_ports::LedgerError::Invariant(message.into()))
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
