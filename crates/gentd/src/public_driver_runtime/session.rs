//! Common durable recording of already-normalized Claude or Codex wire facts.
//!
//! This adapter creates one daemon-owned atomic ledger batch before a future session supervisor
//! may publish a delta. It accepts no raw provider output or provider-native session identity.

use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::NormalizedSessionBatchLedger;
use gent_runtime::RuntimeError;
use gent_types::{
    HostEpoch, NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend,
};

#[path = "session_mapping.rs"]
mod mapping;

pub(crate) use mapping::activity_for_lifecycle;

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
use mapping::{activity, transcript_content, transcript_event_id};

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

fn joined(facts: Vec<NormalizedSessionFact>) -> Vec<NormalizedSessionFact> {
    let mut joined: Vec<NormalizedSessionFact> = Vec::with_capacity(facts.len());
    for next in facts {
        if !joined.last_mut().is_some_and(|last| absorbed(last, &next)) {
            joined.push(next);
        }
    }
    joined
}

fn absorbed(last: &mut NormalizedSessionFact, next: &NormalizedSessionFact) -> bool {
    match (&mut last.fact, &next.fact) {
        (PublicWireFact::Event(event), PublicWireFact::Event(more)) => {
            last.run_id == next.run_id
                && last.turn_id == next.turn_id
                && event.absorb_fragment(more)
        }
        _ => false,
    }
}

pub(crate) fn record_session_facts(
    ledger: &impl NormalizedSessionBatchLedger,
    coordinator_id: &str,
    facts: Vec<NormalizedSessionFact>,
) -> Result<(), RuntimeError> {
    if facts.is_empty() {
        return Ok(());
    }
    let batches = joined(facts)
        .iter()
        .map(|input| {
            validate(input)?;
            batch(coordinator_id, input)
        })
        .collect::<Result<Vec<_>, _>>()?;
    ledger.append_normalized_session_batches(&batches)?;
    Ok(())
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
#[path = "../streamed_fragment_tests.rs"]
mod streamed_fragment_tests;
#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
