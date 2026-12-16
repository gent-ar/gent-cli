use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{AgentChatPromptDispatchLedger, LedgerError};
use gent_runtime::RuntimeError;
use gent_types::{HostEpoch, NormalizedProviderEvent, ProviderFailureClassification};

use super::PublicDriversRuntime;

pub(crate) const RUN_FAILURE_NOTICE: &str = "Gent stopped this turn because its provider session failed. Other conversations are unaffected.";

pub(crate) fn storage_full(error: &RuntimeError) -> bool {
    matches!(error, RuntimeError::Ledger(error) if error.is_storage_full())
}

pub(crate) fn is_daemon_fatal(error: &RuntimeError) -> bool {
    !storage_full(error)
        && matches!(
            error,
            RuntimeError::Ledger(
                LedgerError::Storage(_)
                    | LedgerError::StaleEpoch { .. }
                    | LedgerError::IngressClosed { .. }
            )
        )
}

pub(crate) fn failure_notice(error: &RuntimeError) -> String {
    format!("{RUN_FAILURE_NOTICE}\n\nReason: {error}")
}

pub(crate) fn failure_fact(error: &RuntimeError) -> PublicWireFact {
    PublicWireFact::Event(NormalizedProviderEvent::ProviderFailure {
        classification: ProviderFailureClassification::Lifecycle,
        message: failure_notice(error),
        resets_at: None,
    })
}

pub(crate) fn tolerate_run_scoped<T>(
    step: Result<T, RuntimeError>,
) -> Result<Option<T>, RuntimeError> {
    match step {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_daemon_fatal(&error) || storage_full(&error) => Err(error),
        Err(_) => Ok(None),
    }
}

impl<L: AgentChatPromptDispatchLedger, D, R> PublicDriversRuntime<L, D, R> {
    pub(crate) fn interrupt_storage_blocked_prompt(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
    ) -> Result<(), RuntimeError> {
        self.ledger.interrupt_agent_chat_prompt_for_storage(
            message_id,
            coordinator_id,
            host_epoch,
        )?;
        Ok(())
    }

    pub(crate) fn fail_claimed_prompt(
        &self,
        message_id: &str,
        coordinator_id: &str,
        host_epoch: HostEpoch,
        error: &RuntimeError,
    ) -> Result<(), RuntimeError> {
        let notice = failure_notice(error);
        let code = match error {
            RuntimeError::ProviderRun(error) => error.failure_code(),
            _ => None,
        };
        match self
            .dispatches
            .fail_prelaunch(message_id, coordinator_id, host_epoch, &notice, code)
        {
            Ok(()) => Ok(()),
            Err(error) if is_daemon_fatal(&error) || storage_full(&error) => Err(error),
            Err(_) => tolerate_run_scoped(
                self.ledger
                    .record_agent_chat_prompt_failure_notice(
                        message_id,
                        coordinator_id,
                        host_epoch,
                        &notice,
                        code,
                    )
                    .map_err(RuntimeError::from),
            )
            .map(|_| ()),
        }
    }
}

pub(crate) fn provider_exited(provider: &str, code: Option<i32>) -> RuntimeError {
    let status = code.map_or_else(|| "unknown".into(), |code| code.to_string());
    RuntimeError::ProviderRun(gent_ports::PublicProviderRunError::Failed(format!(
        "{provider} exited before completing the turn (process status {status})."
    )))
}
