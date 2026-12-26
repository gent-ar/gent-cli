use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{
    ClaurstFactValue, ClaurstNormalizedFact, Ledger, NormalizedSessionBatchLedger,
    PrivateClaurstBridge, RunCheckpointLedger, RunLifecycleFactLedger, TranscriptLedger,
};
use gent_runtime::{ProviderLifecycleEffect, RuntimeError};
use gent_types::HostEpoch;

use crate::public_driver_runtime::{NormalizedSessionFact, session::record_session_facts};

use super::validation::event_id;
use super::{BoundSource, PrivateClaurstIngress};

impl<L, B> PrivateClaurstIngress<L, B>
where
    L: Clone
        + std::fmt::Debug
        + Ledger
        + gent_ports::GoalLedger
        + RunCheckpointLedger
        + RunLifecycleFactLedger
        + NormalizedSessionBatchLedger
        + TranscriptLedger,
    B: PrivateClaurstBridge,
{
    pub(super) fn record_facts(
        &self,
        state: &BoundSource,
        facts: &[ClaurstNormalizedFact],
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        let binding = &state.binding;
        let (Some(conversation_id), Some(turn_id)) =
            (state.conversation_id.as_ref(), state.turn_id.as_ref())
        else {
            for fact in facts {
                self.record_lifecycle_fact(binding, fact, host_epoch)?;
            }
            return Ok(());
        };
        let source_event =
            |kind: &str, cursor| event_id(&binding.source_id, &format!("{kind}-{cursor}"));
        let facts = facts
            .iter()
            .map(|fact| NormalizedSessionFact {
                run_id: binding.run_id.clone(),
                conversation_id: conversation_id.0.clone(),
                turn_id: turn_id.clone(),
                host_epoch,
                lifecycle_event_id: source_event("fact", fact.cursor),
                transcript_event_id: source_event("transcript", fact.cursor),
                activity_event_id: source_event("activity", fact.cursor),
                fact: match &fact.value {
                    ClaurstFactValue::Event(event) => PublicWireFact::Event(event.clone()),
                    ClaurstFactValue::Lifecycle(signal) => {
                        PublicWireFact::Lifecycle(signal.clone())
                    }
                },
            })
            .collect();
        record_session_facts(&self.ledger, &self.coordinator_id, facts)
    }

    fn record_lifecycle_fact(
        &self,
        binding: &gent_ports::ClaurstSessionBinding,
        fact: &ClaurstNormalizedFact,
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        let effect = match &fact.value {
            ClaurstFactValue::Event(event) => ProviderLifecycleEffect::Normalized(event.clone()),
            ClaurstFactValue::Lifecycle(signal) => {
                ProviderLifecycleEffect::Lifecycle(signal.clone())
            }
        };
        self.lifecycle.record(
            event_id(&binding.source_id, &format!("fact-{}", fact.cursor)),
            &binding.run_id,
            &self.coordinator_id,
            host_epoch,
            effect,
        )?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "private_claurst_ingress_projection_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "private_claurst_ingress_failure_code_tests.rs"]
mod failure_code_tests;
