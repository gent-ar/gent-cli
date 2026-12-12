//! Daemon composition of observer and explicitly approved durable-chat services.

use std::sync::Arc;

use crate::dependency_actions::ObserverDependencyExecutor;
use crate::dependency_catalog::DependencyCatalog;
use crate::provider_readiness_boundary::ProviderReadinessPort;
use crate::public_runs::{DaemonPublicRuns, observer_service};
use crate::runtime_update_config::DaemonRuntimeUpdateChecks;
use gent_runtime::{
    AgentChatConversationService, AgentChatPromptService, AgentChatReadService,
    AgentChatSelectionGate, AgentChatSelectionSwitchService, AgentChatSessionService,
    AllowAnyAgentChatSelection, AttachmentService, AutomationService, ConversationActivityService,
    Coordinator, DependencyActionService, GoalService, OrchestrationService, ReviewedPlanService,
    RuntimeMaintenanceService,
};
use gent_store::{FileAttachmentBlobs, SqliteLedger};
use observer_gates::{
    activity_authority, automation_authority, chat_authority, checkpoint_authority, fork_authority,
    goal_authority, maintenance_authority, orchestration_authority, prompt_authority,
    reviewed_plan_authority, session_authority, side_question_authority, switch_authority,
};

type RuntimeSelectionGate = Arc<dyn AgentChatSelectionGate>;

#[path = "runtime_facade_authority.rs"]
mod authority;
#[path = "runtime_facade_automations.rs"]
mod automations;
#[path = "runtime_facade_chat_reads.rs"]
mod chat_reads;
#[path = "runtime_facade_commands.rs"]
mod commands;
#[path = "runtime_facade_composition.rs"]
mod composition;
#[path = "runtime_facade_conversation_links.rs"]
mod conversation_links;
#[cfg(test)]
#[path = "runtime_facade_conversation_links_test_support.rs"]
mod conversation_links_test_support;
#[path = "runtime_facade_documents.rs"]
mod documents;
#[path = "runtime_facade_api_intents.rs"]
mod intents;
#[path = "runtime_facade_api_local_models.rs"]
mod local_models;
#[path = "model_catalog.rs"]
pub(crate) mod model_catalog;
#[path = "runtime_facade_observer_gates.rs"]
mod observer_gates;
#[path = "runtime_facade_owner_control.rs"]
mod owner_control;
#[path = "runtime_facade_prompt_admission.rs"]
mod prompt_admission;
pub(crate) use owner_control::RuntimeOwnerControlPort;
#[path = "runtime_facade_provider_ports.rs"]
mod provider_ports;
#[path = "runtime_facade_api.rs"]
mod runtime_api;
#[path = "runtime_facade_session_continuation.rs"]
mod session_continuation;
#[path = "runtime_facade_side_questions.rs"]
mod side_questions;
#[path = "runtime_facade_targeted_steer.rs"]
mod targeted_steer;
#[path = "runtime_facade_transcript_import.rs"]
mod transcript_import;
#[path = "runtime_facade_user_commands.rs"]
mod user_commands;
pub(crate) use model_catalog::transport::ModelCatalogPort;

#[cfg(test)]
pub(crate) use composition::build_runtime;
pub(crate) use composition::{
    DaemonCompositionState, build_runtime_with_update_checks, fence_open_predecessor,
};

#[derive(Clone)]
pub(crate) struct RuntimeFacade {
    agent_chat_conversations: AgentChatConversationService<SqliteLedger, RuntimeSelectionGate>,
    agent_chat_prompts: AgentChatPromptService<SqliteLedger>,
    agent_chat_switches: AgentChatSelectionSwitchService<SqliteLedger, RuntimeSelectionGate>,
    agent_chat_forks: gent_runtime::AgentChatForkService<SqliteLedger>,
    automations: AutomationService<SqliteLedger>,
    agent_chat_sessions: AgentChatSessionService<SqliteLedger>,
    agent_chat_reads: Option<AgentChatReadService<SqliteLedger>>,
    provider_readiness: Option<Arc<dyn ProviderReadinessPort>>,
    prompt_provider_provision:
        Option<Arc<dyn crate::prompt_provider_provision_boundary::PromptProviderProvisionPort>>,
    provider_auth: Option<Arc<dyn crate::provider_auth_api::ProviderAuthPort>>,
    local_models: Option<crate::standalone_authority_composition::StandaloneClaurstModels>,
    mcp_server_count: u16,
    mcp_server_names: Vec<String>,
    local_model_events: SqliteLedger,
    transcript_import_ledger: SqliteLedger,
    conversation_links: Option<SqliteLedger>,
    turn_follow_source: Option<SqliteLedger>,
    conversation_activity: ConversationActivityService<SqliteLedger>,
    ordinary_prompt_ingress:
        Option<crate::ordinary_lifecycle_cadence::OrdinaryPromptIngress<SqliteLedger>>,
    agent_chat_permission_port:
        Option<std::sync::Arc<dyn crate::agent_chat_permission_api::AgentChatPermissionPort>>,
    model_catalog: Option<Arc<dyn ModelCatalogPort>>,
    goals: GoalService<SqliteLedger>,
    prompt_templates: gent_runtime::PromptTemplateService<SqliteLedger>,
    reviewed_plans: ReviewedPlanService<SqliteLedger>,
    orchestration: OrchestrationService<SqliteLedger>,
    runtime_maintenance: RuntimeMaintenanceService<SqliteLedger>,
    attachments: AttachmentService<SqliteLedger, FileAttachmentBlobs>,
    agent_chat_checkpoints:
        gent_runtime::AgentChatCheckpointService<SqliteLedger, FileAttachmentBlobs>,
    agent_chat_side_questions: gent_runtime::AgentChatSideQuestionService<SqliteLedger>,
    agent_chat_side_question_runners:
        Option<crate::agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources>,
    coordinator: Coordinator<SqliteLedger>,
    dependencies: DependencyCatalog,
    dependency_actions: DependencyActionService<SqliteLedger, ObserverDependencyExecutor>,
    public_runs: DaemonPublicRuns,
    runtime_update_checks: Option<DaemonRuntimeUpdateChecks>,
    user_commands: Option<crate::user_command_runner::UserCommands>,
}

impl RuntimeFacade {
    /// Builds the current facade from one already-open daemon composition state.
    ///
    /// # Errors
    /// Returns an error when the durable attachment store cannot open.
    pub(crate) fn from_state(
        state: DaemonCompositionState,
        runtime_update_checks: Option<DaemonRuntimeUpdateChecks>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::from_state_inner(
            state,
            runtime_update_checks,
            None,
            None,
            None,
            None,
            None,
            0,
            Vec::new(),
            None,
            Arc::new(AllowAnyAgentChatSelection),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_state_inner(
        state: DaemonCompositionState,
        runtime_update_checks: Option<DaemonRuntimeUpdateChecks>,
        ordinary_prompt_ingress: Option<
            crate::ordinary_lifecycle_cadence::OrdinaryPromptIngress<SqliteLedger>,
        >,
        provider_readiness: Option<Arc<dyn ProviderReadinessPort>>,
        prompt_provider_provision: Option<
            Arc<dyn crate::prompt_provider_provision_boundary::PromptProviderProvisionPort>,
        >,
        provider_auth: Option<Arc<dyn crate::provider_auth_api::ProviderAuthPort>>,
        local_models: Option<crate::standalone_authority_composition::StandaloneClaurstModels>,
        mcp_server_count: u16,
        mcp_server_names: Vec<String>,
        agent_chat_permission_port: Option<
            std::sync::Arc<dyn crate::agent_chat_permission_api::AgentChatPermissionPort>,
        >,
        selection_gate: RuntimeSelectionGate,
        agent_chat_side_question_runners: Option<
            crate::agent_chat_side_question_runners::AgentChatSideQuestionRunnerSources,
        >,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let DaemonCompositionState {
            data_dir,
            ledger,
            coordinator,
            capability_profile,
            compatibility,
        } = state;
        if capability_profile.provider_readiness_enabled() && provider_readiness.is_none() {
            return Err(
                "provider readiness requires an explicit private authority composition".into(),
            );
        }
        if !capability_profile.provider_readiness_enabled() && provider_readiness.is_some() {
            return Err(
                "provider readiness authority requires its typed capability profile".into(),
            );
        }
        if capability_profile.prompt_provider_provision_enabled()
            != prompt_provider_provision.is_some()
        {
            return Err(
                "prompt provider provision requires an explicit typed authority composition".into(),
            );
        }
        if capability_profile.provider_auth_enabled() != provider_auth.is_some() {
            return Err("provider authentication requires an explicit standalone authority".into());
        }
        if capability_profile.local_models_enabled() != local_models.is_some() {
            return Err("local models require an explicit curated catalogue composition".into());
        }
        if capability_profile.agent_chat_permissions_enabled()
            != agent_chat_permission_port.is_some()
        {
            return Err(
                "agent-chat permissions require an explicit async receipt authority".into(),
            );
        }
        let agent_chat_enabled = capability_profile.agent_chat_enabled();
        let reviewed_plan_enabled = capability_profile.reviewed_plans_enabled();
        let maintenance_enabled = capability_profile.runtime_maintenance_enabled();
        let attachments = AttachmentService::new(
            ledger.clone(),
            FileAttachmentBlobs::open(data_dir.join("attachments"))?,
        );
        let agent_chat_checkpoints = gent_runtime::AgentChatCheckpointService::new(
            ledger.clone(),
            FileAttachmentBlobs::open(data_dir.join("attachments"))?,
            checkpoint_authority(agent_chat_enabled),
        );
        let turn_follow_source = capability_profile
            .turn_follow_enabled()
            .then(|| ledger.clone());
        let conversation_activity = ConversationActivityService::new(
            ledger.clone(),
            activity_authority(capability_profile.conversation_activity_enabled()),
        );
        let dependencies = DependencyCatalog::with_private_prefix(
            compatibility.clone(),
            data_dir.join("providers").join("npm-global"),
        );
        Ok(Self {
            agent_chat_conversations: AgentChatConversationService::with_selection_gate(
                ledger.clone(),
                chat_authority(agent_chat_enabled),
                Arc::clone(&selection_gate),
            ),
            agent_chat_prompts: AgentChatPromptService::new(
                ledger.clone(),
                prompt_authority(agent_chat_enabled),
            ),
            agent_chat_switches: AgentChatSelectionSwitchService::with_selection_gate(
                ledger.clone(),
                switch_authority(agent_chat_enabled),
                selection_gate,
            ),
            agent_chat_forks: gent_runtime::AgentChatForkService::new(
                ledger.clone(),
                fork_authority(agent_chat_enabled),
            ),
            automations: AutomationService::new(
                ledger.clone(),
                automation_authority(agent_chat_enabled),
            ),
            agent_chat_sessions: AgentChatSessionService::new(
                ledger.clone(),
                session_authority(agent_chat_enabled),
            ),
            agent_chat_reads: agent_chat_enabled.then(|| AgentChatReadService::new(ledger.clone())),
            provider_readiness,
            prompt_provider_provision,
            provider_auth,
            local_models,
            mcp_server_count,
            mcp_server_names,
            local_model_events: ledger.clone(),
            transcript_import_ledger: ledger.clone(),
            conversation_links: agent_chat_enabled.then(|| ledger.clone()),
            agent_chat_permission_port,
            model_catalog: None,
            turn_follow_source,
            conversation_activity,
            ordinary_prompt_ingress,
            goals: GoalService::new(ledger.clone(), goal_authority(agent_chat_enabled)),
            prompt_templates: gent_runtime::PromptTemplateService::new(ledger.clone()),
            reviewed_plans: ReviewedPlanService::new(
                ledger.clone(),
                reviewed_plan_authority(reviewed_plan_enabled),
            ),
            orchestration: OrchestrationService::new(
                ledger.clone(),
                orchestration_authority(agent_chat_enabled),
            ),
            runtime_maintenance: RuntimeMaintenanceService::new(
                ledger.clone(),
                maintenance_authority(maintenance_enabled),
            ),
            public_runs: observer_service(coordinator.clone(), compatibility.clone()),
            runtime_update_checks,
            attachments,
            agent_chat_checkpoints,
            agent_chat_side_questions: gent_runtime::AgentChatSideQuestionService::new(
                ledger.clone(),
                side_question_authority(agent_chat_enabled),
            ),
            agent_chat_side_question_runners,
            coordinator,
            dependencies,
            dependency_actions: DependencyActionService::new(ledger, ObserverDependencyExecutor),
            user_commands: agent_chat_enabled
                .then(crate::user_command_runner::UserCommands::default),
        })
    }
}
