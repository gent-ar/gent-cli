use std::sync::Arc;

use gent_runtime::{AgentChatSelectionGate, ProviderModeSelectionGate};
use gent_types::{AgentChatMode, AgentChatProvider};

use super::{DaemonCompositionState, RuntimeFacade};
use crate::runtime_update_config::DaemonRuntimeUpdateChecks;

impl RuntimeFacade {
    #[must_use]
    pub(crate) fn with_standalone_doctor(
        mut self,
        doctor: crate::dependency_catalog::standalone::StandaloneDoctor,
    ) -> Self {
        self.dependencies = self.dependencies.for_standalone(doctor);
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_state_with_standalone_authority(
        state: DaemonCompositionState,
        runtime_update_checks: Option<DaemonRuntimeUpdateChecks>,
        prompt_ingress: crate::ordinary_lifecycle_cadence::OrdinaryPromptIngress<
            gent_store::SqliteLedger,
        >,
        local_models: crate::standalone_authority_composition::StandaloneClaurstModels,
        provider_readiness: Option<
            Arc<dyn crate::provider_readiness_boundary::ProviderReadinessPort>,
        >,
        prompt_provider_provision: Option<
            Arc<dyn crate::prompt_provider_provision_boundary::PromptProviderProvisionPort>,
        >,
        provider_auth: Option<Arc<dyn crate::provider_auth_api::ProviderAuthPort>>,
        mcp_server_names: Vec<String>,
        agent_chat_side_question_runners: Option<
            crate::agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
        >,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if !state.capability_profile().local_models_enabled() {
            return Err("standalone local models require their typed capability profile".into());
        }
        let permission_port = state
            .capability_profile()
            .agent_chat_permissions_enabled()
            .then(|| {
                std::sync::Arc::new(
                    crate::agent_chat_permission_api::StandaloneAgentChatPermissionPort::new(
                        state.ledger().clone(),
                        prompt_ingress.clone(),
                        state.data_dir().join("attachments"),
                    ),
                )
                    as std::sync::Arc<dyn crate::agent_chat_permission_api::AgentChatPermissionPort>
            });
        let selection_gate = StandaloneSelectionGate::new(local_models.provisioner.clone());
        Self::from_state_inner(
            state,
            runtime_update_checks,
            Some(prompt_ingress),
            provider_readiness,
            prompt_provider_provision,
            provider_auth,
            Some(local_models),
            mcp_server_names,
            permission_port,
            Arc::new(selection_gate),
            agent_chat_side_question_runners,
        )
    }

    #[cfg(test)]
    pub(crate) fn answering_with(
        state: DaemonCompositionState,
        port: Arc<dyn crate::agent_chat_permission_api::AgentChatPermissionPort>,
    ) -> Self {
        let gate =
            ProviderModeSelectionGate::new([AgentChatProvider::Codex], [AgentChatMode::Agent]);
        Self::from_state_inner(
            state,
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(),
            Some(port),
            Arc::new(gate),
            None,
        )
        .unwrap()
    }
}

#[derive(Debug)]
struct StandaloneSelectionGate {
    provider_modes: ProviderModeSelectionGate,
    claurst_models: crate::local_model_provisioning::LocalModelProvisioner,
}

impl StandaloneSelectionGate {
    fn new(claurst_models: crate::local_model_provisioning::LocalModelProvisioner) -> Self {
        Self {
            provider_modes: ProviderModeSelectionGate::new(
                [
                    AgentChatProvider::Claude,
                    AgentChatProvider::Codex,
                    AgentChatProvider::Claurst,
                ],
                [
                    AgentChatMode::Ask,
                    AgentChatMode::Plan,
                    AgentChatMode::Agent,
                ],
            ),
            claurst_models,
        }
    }
}

impl AgentChatSelectionGate for StandaloneSelectionGate {
    fn allows(&self, selection: &gent_types::AgentChatSelection) -> bool {
        self.provider_modes.allows(selection)
            && (selection.provider != AgentChatProvider::Claurst
                || self.claurst_models.model(&selection.model).is_ok())
    }
}

#[cfg(test)]
#[path = "runtime_facade_standalone_selection_tests.rs"]
mod standalone_selection_tests;
#[cfg(test)]
#[path = "runtime_facade_steer_goal_tests.rs"]
mod steer_goal_tests;
