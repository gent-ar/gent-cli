use std::sync::Arc;

use gent_ports::AgentChatReadLedger;

use gent_protocol::{PromptProviderProvisionFrame, PromptProviderProvisionState};
use gent_types::{AgentChatPromptDisposition, AgentChatProvider};

use crate::prompt_provider_provision_boundary::PromptProviderProvisionPort;

use super::{
    OrdinaryPromptIngress, OrdinaryPromptWake, PromptCommitWake, PromptWake,
    StandalonePromptRelease,
};

impl<L: AgentChatReadLedger> OrdinaryPromptIngress<L> {
    pub(crate) fn steer_run(
        &self,
        provider: AgentChatProvider,
        prompt: PromptWake,
        interrupt: Option<&str>,
    ) {
        if let Some(turn_id) = interrupt {
            match self.interrupt_begun_turn(provider, &prompt.run_id.0, turn_id, None) {
                Ok(()) => return,
                Err(error) => eprintln!("send now did not interrupt turn {turn_id}: {error}"),
            }
        }
        if let Err(error) = self.wake_run(provider, prompt) {
            eprintln!("send now did not wake {provider:?}: {error}");
            self.notify_providers();
        }
    }

    pub(crate) fn wake_run(
        &self,
        provider: AgentChatProvider,
        prompt: PromptWake,
    ) -> Result<(), String> {
        if provider == AgentChatProvider::Claurst {
            if let Some(notify) = &self.async_claurst_notify {
                notify.notify_one();
            }
            return Ok(());
        }
        OrdinaryPromptWake {
            control: self.control.clone(),
            router: Arc::clone(&self.wake.router),
            notify: Arc::clone(&self.wake.notify),
        }
        .wake_after_prompt_commit(prompt)
    }
}

#[derive(Clone)]
pub(crate) struct ProvisionedPromptWake<L> {
    provision: Arc<dyn PromptProviderProvisionPort>,
    ingress: OrdinaryPromptIngress<L>,
}

impl<L> ProvisionedPromptWake<L> {
    pub(crate) fn new(
        provision: Arc<dyn PromptProviderProvisionPort>,
        ingress: OrdinaryPromptIngress<L>,
    ) -> Self {
        Self { provision, ingress }
    }
}

impl<L: AgentChatReadLedger + Clone + Send + Sync + 'static> PromptProviderProvisionPort
    for ProvisionedPromptWake<L>
{
    fn managed_plan(
        &self,
        request: gent_protocol::DependencyPlanRequest,
    ) -> Option<gent_protocol::DependencyPlan> {
        self.provision.managed_plan(request)
    }
    fn managed_action(
        &self,
        request: gent_protocol::DependencyActionRequest,
    ) -> Option<Result<gent_protocol::DependencyActionResult, String>> {
        let result = if request.action == gent_protocol::DependencyAction::Update {
            crate::private_provider_provisioning::managed_actions::with_operation(
                &self.ingress.control,
                || self.provision.managed_action(request),
            )
        } else {
            self.provision.managed_action(request)
        };
        if matches!(result, Some(Ok(_))) {
            self.ingress.release_provider_holds();
        }
        result
    }
    fn confirm(
        &self,
        frame: PromptProviderProvisionFrame,
        progress: &dyn Fn(gent_types::ProviderInstallProgress),
    ) -> Result<PromptProviderProvisionFrame, String> {
        let _operation = self
            .ingress
            .control
            .acquire_operation()
            .map_err(|_| "provider install admission is unavailable")?;
        let reply = self.provision.confirm(frame, progress)?;
        if let PromptProviderProvisionFrame::Result {
            prompt_receipt_id,
            conversation_id,
            run_id,
            state: PromptProviderProvisionState::Completed,
            ..
        } = &reply
        {
            let prompt = PromptWake {
                conversation_id: conversation_id.clone(),
                run_id: run_id.clone(),
                receipt_id: prompt_receipt_id.clone(),
                disposition: AgentChatPromptDisposition::Send,
            };
            match &self.ingress.standalone_readiness {
                Some(readiness) => self.ingress.wake.schedule(prompt, Arc::clone(readiness)),
                None => OrdinaryPromptWake {
                    control: self.ingress.control.clone(),
                    router: Arc::clone(&self.ingress.wake.router),
                    notify: Arc::clone(&self.ingress.wake.notify),
                }
                .wake_after_prompt_commit(prompt)?,
            }
            self.ingress.release_provider_holds();
        }
        Ok(reply)
    }
}

impl<L: AgentChatReadLedger + 'static> OrdinaryPromptWake<L> {
    pub(super) fn schedule(&self, prompt: PromptWake, readiness: Arc<dyn StandalonePromptRelease>) {
        let control = self.control.clone();
        let router = Arc::clone(&self.router);
        let notify = Arc::clone(&self.notify);
        std::thread::spawn(move || {
            let Ok(_operation) = control.acquire_operation() else {
                return;
            };
            let result = router
                .lock()
                .map_err(|_| "ordinary lifecycle router is unavailable".to_owned())
                .and_then(|mut router| {
                    router
                        .wake_after_prompt_commit(prompt.clone())
                        .map_err(|_| "Gent could not prepare the selected provider.".to_owned())
                });
            match result {
                Ok(()) => notify.notify_one(),
                Err(reason) => {
                    let _ = readiness.fail(&prompt, &reason);
                }
            }
        });
    }
}

impl<L: AgentChatReadLedger> PromptCommitWake for OrdinaryPromptWake<L> {
    type Error = String;

    fn wake_after_prompt_commit(&mut self, prompt: PromptWake) -> Result<(), Self::Error> {
        self.router
            .lock()
            .map_err(|_| "ordinary lifecycle router is unavailable".to_owned())?
            .wake_after_prompt_commit(prompt)
            .map_err(|_| "ordinary lifecycle wake was rejected".to_owned())?;
        self.notify.notify_one();
        Ok(())
    }
}
