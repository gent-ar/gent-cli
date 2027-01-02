use gent_protocol::AGENT_CHAT_USER_COMMAND_CAPABILITY;
use gent_protocol::PROVIDER_AUTH_LOGOUT_CAPABILITY;
use gent_protocol::agent_chat_commands::AGENT_CHAT_COMMANDS_CAPABILITY;
use gent_protocol::agent_chat_receipt_lookup::AGENT_CHAT_RECEIPT_LOOKUP_CAPABILITY;
use gent_protocol::conversation_links::CONVERSATION_LINKS_CAPABILITY;
use gent_protocol::model_catalog::{
    LOCAL_MODEL_FILES_CAPABILITY, MODEL_CATALOG_CAPABILITY, MODEL_CATALOG_DETAILS_CAPABILITY,
    MODEL_CATALOG_SUBAGENTS_CAPABILITY,
};
use gent_protocol::speech_catalog::SPEECH_CATALOG_CAPABILITY;
use gent_protocol::{
    AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY, AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY,
    AGENT_CHAT_CHECKPOINT_CAPABILITY, AGENT_CHAT_CONVERSATION_CONFIG_CAPABILITY,
    AGENT_CHAT_CONVERSATION_STATE_CAPABILITY, AGENT_CHAT_CONVERSATIONS_CAPABILITY,
    AGENT_CHAT_INTENTS_CAPABILITY, AGENT_CHAT_LINKED_PERMISSIONS_CAPABILITY,
    AGENT_CHAT_PERMISSION_COMMAND_GRANTS_CAPABILITY, AGENT_CHAT_PERMISSIONS_CAPABILITY,
    AGENT_CHAT_PROJECTION_CAPABILITY, AGENT_CHAT_PROJECTION_WINDOW_CAPABILITY,
    AGENT_CHAT_PROVIDER_WARM_CAPABILITY, AGENT_CHAT_SESSIONS_CAPABILITY,
    AGENT_CHAT_SIDE_QUESTION_CAPABILITY, AGENT_CHAT_STEER_ENQUEUE_CAPABILITY,
    AGENT_CHAT_STEER_TURN_CAPABILITY, AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY,
    AGENT_CHAT_TRANSCRIPT_CAPABILITY, AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY,
    AGENT_CHAT_TURN_FOLLOW_CAPABILITY, ATTACHMENTS_CAPABILITY, AUTOMATIONS_CAPABILITY,
    CONVERSATION_ACTIVITY_CAPABILITY, CONVERSATION_BACKGROUND_WORK_CAPABILITY,
    CONVERSATION_CONTENT_CAPABILITY, CONVERSATION_INDEX_CAPABILITY, CONVERSATION_STATUS_CAPABILITY,
    CONVERSATION_SUMMARY_SETTINGS_CAPABILITY, CONVERSATION_TIMELINE_CAPABILITY,
    EVENT_STREAM_CAPABILITY, FORGE_CONNECTORS_CAPABILITY, GOAL_CAPABILITY, LOCAL_MODELS_CAPABILITY,
    ORCHESTRATION_CAPABILITY, PROMPT_PROVIDER_PROVISION_CAPABILITY, PROVIDER_AUTH_CAPABILITY,
    PROVIDER_READINESS_CAPABILITY, REVIEWED_PLAN_CAPABILITY, RUNTIME_MAINTENANCE_CAPABILITY,
    RUNTIME_UPDATE_CHECK_CAPABILITY, WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY,
    WORKSPACE_GIT_PULL_REQUEST_CAPABILITY,
};
use gent_protocol::{
    AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY, AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY,
};
use gent_types::CapabilitySet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeCapability {
    AgentChatIntents,
    Attachments,
    Decisions,
    EventStream,
    Events,
    HostEpoch,
    PermissionPolicies,
    Receipts,
}

impl RuntimeCapability {
    const fn wire_name(self) -> &'static str {
        match self {
            Self::AgentChatIntents => AGENT_CHAT_INTENTS_CAPABILITY,
            Self::Attachments => ATTACHMENTS_CAPABILITY,
            Self::Decisions => "decisions",
            Self::EventStream => EVENT_STREAM_CAPABILITY,
            Self::Events => "events",
            Self::HostEpoch => "host-epoch",
            Self::PermissionPolicies => gent_protocol::PERMISSION_POLICY_CAPABILITY,
            Self::Receipts => "receipts",
        }
    }
}

const DECLARED: [RuntimeCapability; 7] = [
    RuntimeCapability::Attachments,
    RuntimeCapability::Decisions,
    RuntimeCapability::EventStream,
    RuntimeCapability::Events,
    RuntimeCapability::HostEpoch,
    RuntimeCapability::PermissionPolicies,
    RuntimeCapability::Receipts,
];

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum CatalogError {
    #[error("declared capability is not observed: {0}")]
    DeclaredButUnavailable(String),
    #[error("observed capability is absent from the catalog: {0}")]
    UndeclaredObserved(String),
}

pub fn reconcile(declared: &CapabilitySet, observed: &CapabilitySet) -> Result<(), CatalogError> {
    for capability in &declared.0 {
        if !observed.0.contains(capability) {
            return Err(CatalogError::DeclaredButUnavailable(capability.clone()));
        }
    }
    for capability in &observed.0 {
        if !declared.0.contains(capability) {
            return Err(CatalogError::UndeclaredObserved(capability.clone()));
        }
    }
    Ok(())
}

#[must_use]
pub fn declared_capabilities() -> CapabilitySet {
    declared_capabilities_with_agent_chat(false)
}

#[must_use]
pub fn declared_capabilities_with_agent_chat(agent_chat_enabled: bool) -> CapabilitySet {
    let profile = RuntimeCapabilityProfile::new(
        agent_chat_enabled.then_some(RuntimeCapabilityFeature::AgentChat),
    );
    declared_capabilities_with_profiles(&profile)
}

#[must_use]
pub fn declared_capabilities_with_profiles(profile: &RuntimeCapabilityProfile) -> CapabilitySet {
    let agent_chat = profile.agent_chat_enabled();
    let permissions = profile.agent_chat_permissions_enabled();
    let local_models = profile.local_models_enabled();
    let provider_auth = profile.provider_auth_enabled();
    let projection = profile.agent_chat_projection_enabled();
    let accounts = agent_chat && provider_auth;
    let workspace_git = agent_chat && profile.has(RuntimeCapabilityFeature::WorkspaceGit);
    let profiled = [
        (agent_chat, RuntimeCapability::AgentChatIntents.wire_name()),
        (agent_chat, AGENT_CHAT_STEER_TURN_CAPABILITY),
        (agent_chat, AGENT_CHAT_PROVIDER_WARM_CAPABILITY),
        (agent_chat, AGENT_CHAT_STEER_ENQUEUE_CAPABILITY),
        (agent_chat, gent_protocol::AGENT_CHAT_ARCHIVE_CAPABILITY),
        (agent_chat, gent_protocol::AGENT_CHAT_RENAME_CAPABILITY),
        (agent_chat, gent_protocol::AGENT_CHAT_CARRY_OVER_CAPABILITY),
        (agent_chat, AGENT_CHAT_TEMPORARY_CONVERSATIONS_CAPABILITY),
        (agent_chat, AGENT_CHAT_CONVERSATION_STATE_CAPABILITY),
        (agent_chat, gent_protocol::PROVIDER_USAGE_CAPABILITY),
        (agent_chat, CONVERSATION_SUMMARY_SETTINGS_CAPABILITY),
        (agent_chat, CONVERSATION_BACKGROUND_WORK_CAPABILITY),
        (accounts, gent_protocol::PROVIDER_ACCOUNTS_CAPABILITY),
        (accounts, gent_protocol::PROVIDER_DEFAULT_ACCOUNT_CAPABILITY),
        (
            accounts,
            gent_protocol::PROVIDER_STANDARD_ACCOUNT_LABEL_CAPABILITY,
        ),
        (agent_chat, AGENT_CHAT_USER_COMMAND_CAPABILITY),
        (agent_chat, "agent-chat-steer-turn-claude-v1"),
        (agent_chat, "agent-chat-steer-turn-codex-v1"),
        (agent_chat, "agent-chat-steer-turn-claurst-v1"),
        (
            agent_chat && profile.has(RuntimeCapabilityFeature::Sandbox),
            gent_protocol::AGENT_CHAT_SANDBOX_CAPABILITY,
        ),
        (agent_chat, AGENT_CHAT_TRANSCRIPT_IMPORT_CAPABILITY),
        (agent_chat, AGENT_CHAT_CONVERSATIONS_CAPABILITY),
        (agent_chat, AGENT_CHAT_TRANSCRIPT_CAPABILITY),
        (agent_chat, gent_protocol::ATTACHMENT_READ_CAPABILITY),
        (agent_chat, AGENT_CHAT_SESSIONS_CAPABILITY),
        (agent_chat, GOAL_CAPABILITY),
        (agent_chat, CONVERSATION_LINKS_CAPABILITY),
        (agent_chat, ORCHESTRATION_CAPABILITY),
        (agent_chat, AUTOMATIONS_CAPABILITY),
        (agent_chat, FORGE_CONNECTORS_CAPABILITY),
        (agent_chat, AGENT_CHAT_CONVERSATION_CONFIG_CAPABILITY),
        (agent_chat, AGENT_CHAT_CHECKPOINT_CAPABILITY),
        (agent_chat, gent_protocol::AGENT_CHAT_TURN_DIFF_CAPABILITY),
        (agent_chat, AGENT_CHAT_TURN_DIFF_RANGE_CAPABILITY),
        (agent_chat, AGENT_CHAT_SIDE_QUESTION_CAPABILITY),
        (
            agent_chat,
            gent_protocol::agent_chat_interrupt::AGENT_CHAT_INTERRUPT_TURN_ENDED_CAPABILITY,
        ),
        (agent_chat, AGENT_CHAT_COMMANDS_CAPABILITY),
        (
            agent_chat && profile.prompt_templates_enabled(),
            gent_protocol::PROMPT_TEMPLATES_CAPABILITY,
        ),
        (
            agent_chat && profile.has(RuntimeCapabilityFeature::WorkspaceDocuments),
            gent_protocol::WORKSPACE_DOCUMENTS_CAPABILITY,
        ),
        (workspace_git, gent_protocol::WORKSPACE_GIT_CAPABILITY),
        (workspace_git, WORKSPACE_GIT_BRANCH_DIFF_CAPABILITY),
        (workspace_git, gent_protocol::WORKSPACE_GIT_TEXT_CAPABILITY),
        (workspace_git, WORKSPACE_GIT_PULL_REQUEST_CAPABILITY),
        (
            profile.turn_follow_enabled(),
            AGENT_CHAT_TURN_FOLLOW_CAPABILITY,
        ),
        (permissions, AGENT_CHAT_PERMISSIONS_CAPABILITY),
        (permissions, AGENT_CHAT_PERMISSION_COMMAND_GRANTS_CAPABILITY),
        (permissions, AGENT_CHAT_LINKED_PERMISSIONS_CAPABILITY),
        (permissions, AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY),
        (permissions, AGENT_CHAT_RECEIPT_LOOKUP_CAPABILITY),
        (
            profile.conversation_activity_enabled(),
            CONVERSATION_ACTIVITY_CAPABILITY,
        ),
        (projection, AGENT_CHAT_PROJECTION_CAPABILITY),
        (projection, AGENT_CHAT_PROJECTION_WINDOW_CAPABILITY),
        (projection, AGENT_CHAT_BOUNDED_OUTPUT_CAPABILITY),
        (projection, AGENT_CHAT_SUMMARY_FOLLOW_CAPABILITY),
        (profile.reviewed_plans_enabled(), REVIEWED_PLAN_CAPABILITY),
        (
            profile.reviewed_plan_instructions_enabled(),
            gent_protocol::REVIEWED_PLAN_INSTRUCTIONS_CAPABILITY,
        ),
        (
            profile.provider_readiness_enabled(),
            PROVIDER_READINESS_CAPABILITY,
        ),
        (provider_auth, PROVIDER_AUTH_CAPABILITY),
        (provider_auth, PROVIDER_AUTH_LOGOUT_CAPABILITY),
        (
            profile.provider_auth_handoff_enabled(),
            gent_protocol::PROVIDER_AUTH_HANDOFF_CAPABILITY,
        ),
        (
            profile.provider_auth_handoff_enabled(),
            gent_protocol::PROVIDER_AUTH_SIGN_IN_PAGE_CAPABILITY,
        ),
        (
            profile.prompt_provider_provision_enabled(),
            PROMPT_PROVIDER_PROVISION_CAPABILITY,
        ),
        (
            profile.prompt_provider_provision_progress_enabled(),
            gent_protocol::PROMPT_PROVIDER_PROVISION_PROGRESS_CAPABILITY,
        ),
        (
            profile.runtime_update_check_enabled(),
            RUNTIME_UPDATE_CHECK_CAPABILITY,
        ),
        (
            profile.runtime_maintenance_enabled(),
            RUNTIME_MAINTENANCE_CAPABILITY,
        ),
        (profile.local_models_enabled(), LOCAL_MODELS_CAPABILITY),
        (
            profile.runtime_owner_control_enabled(),
            gent_protocol::runtime_owner::RUNTIME_OWNER_CONTROL_CAPABILITY,
        ),
        (
            profile.runtime_owner_control_enabled(),
            gent_protocol::runtime_owner::RUNTIME_OWNER_QUIESCE_REJECTION_CAPABILITY,
        ),
        (
            profile.runtime_owner_control_enabled(),
            gent_protocol::runtime_owner::RUNTIME_OWNER_IDENTITY_CAPABILITY,
        ),
        (local_models, MODEL_CATALOG_CAPABILITY),
        (local_models, LOCAL_MODEL_FILES_CAPABILITY),
        (local_models, MODEL_CATALOG_DETAILS_CAPABILITY),
        (local_models, MODEL_CATALOG_SUBAGENTS_CAPABILITY),
        (true, CONVERSATION_STATUS_CAPABILITY),
        (true, CONVERSATION_INDEX_CAPABILITY),
        (true, CONVERSATION_TIMELINE_CAPABILITY),
        (true, CONVERSATION_CONTENT_CAPABILITY),
        (true, SPEECH_CATALOG_CAPABILITY),
    ];
    let mut capabilities = capability_set(DECLARED);
    capabilities.0.extend(
        profiled
            .into_iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, capability)| capability.to_owned()),
    );
    capabilities
}

#[must_use]
pub fn capability_set(observed: impl IntoIterator<Item = RuntimeCapability>) -> CapabilitySet {
    CapabilitySet(
        observed
            .into_iter()
            .map(|capability| capability.wire_name().into())
            .collect(),
    )
}
#[path = "catalog_profile.rs"]
mod profile;
pub use profile::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
#[path = "catalog_reconciliation.rs"]
mod reconciliation;
pub use reconciliation::validate_observed_capabilities;
#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
