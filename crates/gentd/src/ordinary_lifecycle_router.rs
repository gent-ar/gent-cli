use gent_ports::AgentChatReadLedger;
use gent_runtime::AgentChatReadService;
use gent_types::AgentChatProvider;

use crate::agent_chat_api::{PromptCommitWake, PromptWake};
pub(crate) use crate::ordinary_lifecycle_host::{OrdinaryLifecycleHost, OrdinaryProviderHost};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OrdinaryLifecycleRouterError {
    DurableSelectionUnavailable,
    HostUnavailable(AgentChatProvider),
    DuplicateHost(AgentChatProvider),
    DriveFailed(AgentChatProvider, String),
}

pub(crate) struct OrdinaryPublicLifecycleRouter<L> {
    reads: AgentChatReadService<L>,
    hosts: Vec<Box<dyn OrdinaryLifecycleHost>>,
    peer_woken: Vec<bool>,
    finished: Vec<bool>,
}

impl<L> std::fmt::Debug for OrdinaryPublicLifecycleRouter<L> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OrdinaryPublicLifecycleRouter")
            .field("host_count", &self.hosts.len())
            .finish_non_exhaustive()
    }
}

impl<L> OrdinaryPublicLifecycleRouter<L> {
    pub(crate) fn is_idle(&self) -> bool {
        self.hosts.iter().all(|host| !host.needs_drive())
    }

    pub(crate) fn new(
        reads: AgentChatReadService<L>,
        hosts: Vec<Box<dyn OrdinaryLifecycleHost>>,
    ) -> Result<Self, OrdinaryLifecycleRouterError> {
        for (index, host) in hosts.iter().enumerate() {
            if hosts[..index]
                .iter()
                .any(|previous| previous.provider() == host.provider())
            {
                return Err(OrdinaryLifecycleRouterError::DuplicateHost(host.provider()));
            }
        }
        Ok(Self {
            reads,
            peer_woken: vec![false; hosts.len()],
            finished: vec![false; hosts.len()],
            hosts,
        })
    }

    pub(crate) fn drive_once(&mut self) -> Result<bool, OrdinaryLifecycleRouterError> {
        let mut needs_drive = false;
        for ((host, peer_woken), finished) in self
            .hosts
            .iter_mut()
            .zip(&mut self.peer_woken)
            .zip(&mut self.finished)
        {
            if !host.needs_drive() {
                continue;
            }
            match host.drive() {
                Ok(()) => {}
                Err(
                    crate::ordinary_lifecycle_host::DriveFailure::LedgerBusy(_)
                    | crate::ordinary_lifecycle_host::DriveFailure::StorageFull,
                ) => {
                    needs_drive = true;
                    continue;
                }
                Err(crate::ordinary_lifecycle_host::DriveFailure::Failed(cause)) => {
                    return Err(OrdinaryLifecycleRouterError::DriveFailed(
                        host.provider(),
                        cause,
                    ));
                }
            }
            let still_working = host.needs_drive();
            *finished |= !std::mem::take(peer_woken) && !still_working;
            needs_drive |= still_working;
        }
        Ok(needs_drive)
    }

    pub(crate) fn finished_work(&self) -> bool {
        self.finished.contains(&true)
    }

    pub(crate) fn wake_idle_hosts(&mut self, claurst_finished: bool) {
        let finishers = self.finished.iter().filter(|finished| **finished).count()
            + usize::from(claurst_finished);
        for ((host, peer_woken), finished) in self
            .hosts
            .iter_mut()
            .zip(&mut self.peer_woken)
            .zip(&mut self.finished)
        {
            let peers_finished = finishers > usize::from(std::mem::take(finished));
            if peers_finished && !host.needs_drive() {
                *peer_woken = host.wake().is_ok();
            }
        }
    }

    pub(crate) fn activate_recovery(&mut self) -> Result<(), OrdinaryLifecycleRouterError> {
        self.peer_woken.fill(true);
        for host in &mut self.hosts {
            host.arm_authority_recovery()
                .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(host.provider()))?;
        }
        Ok(())
    }

    pub(crate) fn begin_shutdown_after_recovery(
        &mut self,
    ) -> Result<(), OrdinaryLifecycleRouterError> {
        for host in &mut self.hosts {
            host.begin_shutdown_after_recovery()
                .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(host.provider()))?;
        }
        Ok(())
    }

    pub(crate) fn escalate_shutdown(&mut self) -> Result<(), OrdinaryLifecycleRouterError> {
        for host in &mut self.hosts {
            if host.shutdown_complete() {
                continue;
            }
            host.escalate_shutdown()
                .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(host.provider()))?;
        }
        Ok(())
    }

    #[must_use]
    pub(crate) fn shutdown_complete(&self) -> bool {
        self.hosts.iter().all(|host| host.shutdown_complete())
    }

    pub(crate) fn respond_claude_permission(
        &self,
        run_id: &str,
        request_id: &str,
        behavior: gent_drivers::claude_control::ClaudePermissionBehavior,
        persist_suggestions: bool,
    ) -> Result<(), crate::ordinary_lifecycle_host::Undelivered> {
        self.respond_claude_permission_with_input(
            run_id,
            request_id,
            behavior,
            persist_suggestions,
            None,
        )
    }

    pub(crate) fn respond_claude_permission_with_input(
        &self,
        run_id: &str,
        request_id: &str,
        behavior: gent_drivers::claude_control::ClaudePermissionBehavior,
        persist_suggestions: bool,
        updated_input: Option<serde_json::Value>,
    ) -> Result<(), crate::ordinary_lifecycle_host::Undelivered> {
        self.hosts
            .iter()
            .find(|host| host.provider() == AgentChatProvider::Claude)
            .ok_or(crate::ordinary_lifecycle_host::Undelivered::NotPending)?
            .respond_claude_permission_with_input(
                run_id,
                request_id,
                behavior,
                persist_suggestions,
                updated_input,
            )
    }

    pub(crate) fn respond_codex_permission(
        &self,
        run_id: &str,
        request_id: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        answers: Option<serde_json::Value>,
    ) -> Result<(), crate::ordinary_lifecycle_host::Undelivered> {
        self.hosts
            .iter()
            .find(|host| host.provider() == AgentChatProvider::Codex)
            .ok_or(crate::ordinary_lifecycle_host::Undelivered::NotPending)?
            .respond_codex_permission(run_id, request_id, decision, answers)
    }

    pub(crate) fn interrupt_run(
        &mut self,
        provider: AgentChatProvider,
        run_id: &str,
    ) -> Result<(), OrdinaryLifecycleRouterError> {
        self.hosts
            .iter_mut()
            .find(|host| host.provider() == provider)
            .ok_or(OrdinaryLifecycleRouterError::HostUnavailable(provider))?
            .interrupt_run(run_id)
            .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(provider))
    }

    pub(crate) fn tend_warm_pool(
        &mut self,
        provider: Option<AgentChatProvider>,
        request: &crate::provider_warm_pool::WarmPoolRequest,
    ) -> Result<Option<gent_protocol::ProviderWarmOutcome>, OrdinaryLifecycleRouterError> {
        let mut outcome = None;
        for host in &mut self.hosts {
            if provider.is_some_and(|provider| provider != host.provider()) {
                continue;
            }
            outcome = host
                .tend_warm_pool(request)
                .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(host.provider()))?
                .or(outcome);
        }
        Ok(outcome)
    }

    pub(crate) fn interrupt_turn(
        &mut self,
        provider: AgentChatProvider,
        run_id: &str,
        turn_id: &str,
    ) -> Result<(), OrdinaryLifecycleRouterError> {
        self.hosts
            .iter_mut()
            .find(|host| host.provider() == provider)
            .ok_or(OrdinaryLifecycleRouterError::HostUnavailable(provider))?
            .interrupt_turn(run_id, turn_id)
            .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(provider))
    }
}

impl<L: AgentChatReadLedger> PromptCommitWake for OrdinaryPublicLifecycleRouter<L> {
    type Error = OrdinaryLifecycleRouterError;

    fn wake_after_prompt_commit(&mut self, prompt: PromptWake) -> Result<(), Self::Error> {
        let provider = self
            .reads
            .run_selection(&prompt.conversation_id.0, &prompt.run_id.0)
            .map_err(|_| OrdinaryLifecycleRouterError::DurableSelectionUnavailable)?
            .provider;
        let (host, peer_woken) = self
            .hosts
            .iter_mut()
            .zip(&mut self.peer_woken)
            .find(|(host, _)| host.provider() == provider)
            .ok_or(OrdinaryLifecycleRouterError::HostUnavailable(provider))?;
        *peer_woken = false;
        host.wake()
            .map_err(|()| OrdinaryLifecycleRouterError::HostUnavailable(provider))
    }
}

#[cfg(test)]
#[path = "ordinary_lifecycle_shutdown_tests.rs"]
mod ordinary_lifecycle_shutdown_tests;

#[cfg(test)]
#[path = "ordinary_lifecycle_router_tests.rs"]
mod tests;
