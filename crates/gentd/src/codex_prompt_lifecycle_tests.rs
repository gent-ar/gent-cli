use crate::authority_profile::{AuthorityProfileConfig, PublicDriverApproval, PublicDriverRequest};
use crate::codex_prompt_lifecycle::CodexPromptExecution;
use crate::compatibility_assessment::CompatibilityAssessment;
use ed25519_dalek::{Signer, SigningKey};
use gent_adapters::compatibility::{
    CompatibilityEntry, CompatibilityManifest, SignedCompatibilityManifest, TrustedKeySet,
};
use gent_adapters::compatibility_cache::CachedCompatibilityManifest;
use gent_drivers::codex_prompt_runner::CodexPromptStart;
use gent_drivers::codex_runner::CodexRunnerEffect;
use gent_drivers::codex_session::CodexTurnOptions;
use gent_drivers::interrupt::ProcessTreeSignal;
use gent_ports::{PublicProviderResolver, PublicProviderRunError, PublicProviderRunner};
use gent_types::{
    AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection, RunVersionLock,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
#[derive(Clone, Debug, Default)]
pub(crate) struct Runner {
    pub(crate) state: Arc<Mutex<State>>,
}
#[derive(Default, Debug)]
pub(crate) struct State {
    pub(crate) pending: Option<(String, CodexPromptStart)>,
    pub(crate) mcp_servers: Option<serde_json::Value>,
    pub(crate) starts: usize,
    pub(crate) effects: VecDeque<Vec<CodexRunnerEffect>>,
    pub(crate) run_effects: std::collections::BTreeMap<String, VecDeque<Vec<CodexRunnerEffect>>>,
    pub(crate) poll_failure: bool,
    pub(crate) sessions: std::collections::BTreeSet<String>,
    pub(crate) submitted: Vec<String>,
    pub(crate) resumes: usize,
    pub(crate) signals: Vec<ProcessTreeSignal>,
    pub(crate) turn_interrupts: Vec<String>,
    pub(crate) steers: Vec<(String, String)>,
    pub(crate) turn_pending: bool,
    pub(crate) releases: Vec<String>,
    pub(crate) fail_starts: usize,
    pub(crate) controls: Vec<(String, gent_drivers::codex_control::CodexControlDecision)>,
    pub(crate) settings: Vec<(String, CodexTurnOptions)>,
    pub(crate) settings_live: bool,
}
impl PublicProviderRunner for Runner {
    fn start(&self, run_id: &str, lock: &RunVersionLock) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        assert_eq!(lock.provider, "codex");
        if state.fail_starts > 0 {
            state.fail_starts -= 1;
            return Err(PublicProviderRunError::Failed(
                "codex is not installed".into(),
            ));
        }
        assert_eq!(
            state.pending.as_ref().map(|entry| entry.0.as_str()),
            Some(run_id)
        );
        state.starts += 1;
        state.sessions.insert(run_id.into());
        Ok(())
    }

    fn resume(
        &self,
        run_id: &str,
        _: &RunVersionLock,
        _: &str,
    ) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        assert_eq!(
            state.pending.as_ref().map(|entry| entry.0.as_str()),
            Some(run_id)
        );
        if state.fail_starts > 0 {
            state.fail_starts -= 1;
            return Err(PublicProviderRunError::Failed(
                "codex is not installed".into(),
            ));
        }
        state.resumes += 1;
        state.sessions.insert(run_id.into());
        Ok(())
    }

    fn interrupt(&self, _: &str) -> Result<(), PublicProviderRunError> {
        Ok(())
    }
}

impl CodexPromptExecution for Runner {
    fn prepare_codex_prompt(
        &self,
        run_id: String,
        _conversation_id: String,
        prompt: CodexPromptStart,
    ) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        if state
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| !state.sessions.contains(pending))
        {
            return Err(PublicProviderRunError::Failed("duplicate prompt".into()));
        }
        state.pending = Some((run_id, prompt));
        Ok(())
    }
    fn codex_mcp_servers(&self) -> Result<Option<serde_json::Value>, PublicProviderRunError> {
        Ok(self.state.lock().unwrap().mcp_servers.clone())
    }
    fn cancel_codex_prompt(&self, _: &str) {
        self.state.lock().unwrap().pending = None;
    }
    fn poll_codex_prompt(
        &self,
        run_id: &str,
    ) -> Result<Option<Vec<CodexRunnerEffect>>, PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        if state.poll_failure {
            return Err(PublicProviderRunError::Failed(
                "private runner detail".into(),
            ));
        }
        let effects = match state.run_effects.get_mut(run_id) {
            Some(queue) => queue.pop_front(),
            None => state.effects.pop_front(),
        };
        if effects.as_ref().is_some_and(|effects| {
            effects
                .iter()
                .any(|effect| matches!(effect, CodexRunnerEffect::Exited { .. }))
        }) {
            state.sessions.remove(run_id);
            state.pending = None;
        }
        Ok(effects)
    }
    fn has_codex_session(&self, run_id: &str) -> bool {
        self.state.lock().unwrap().sessions.contains(run_id)
    }

    fn codex_turn_steerable(&self, run_id: &str) -> bool {
        let state = self.state.lock().unwrap();
        state.sessions.contains(run_id) && !state.turn_pending
    }

    fn release_codex_session(&self, run_id: &str) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        state.sessions.remove(run_id);
        if state
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| pending == run_id)
        {
            state.pending = None;
        }
        state.releases.push(run_id.into());
        Ok(())
    }

    fn refresh_codex_mcp_config(&self, _: &str) -> Result<bool, PublicProviderRunError> {
        Ok(false)
    }

    fn update_codex_settings(
        &self,
        run_id: &str,
        options: &CodexTurnOptions,
    ) -> Result<bool, PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        state.settings.push((run_id.into(), options.clone()));
        Ok(state.settings_live)
    }

    fn submit_codex_prompt(
        &self,
        _: &str,
        prompt: &str,
        _: &[serde_json::Value],
        _: Option<&str>,
    ) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        state.submitted.push(prompt.into());
        Ok(())
    }

    fn signal_codex_process(
        &self,
        _: &str,
        signal: ProcessTreeSignal,
    ) -> Result<(), PublicProviderRunError> {
        self.state.lock().unwrap().signals.push(signal);
        Ok(())
    }

    fn interrupt_codex_turn(&self, run_id: &str) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        if state.turn_pending {
            return Err(PublicProviderRunError::Failed("turn not active".into()));
        }
        state.turn_interrupts.push(run_id.into());
        Ok(())
    }

    fn steer_codex_turn(
        &self,
        _: &str,
        message_id: &str,
        prompt: &str,
        _: &[serde_json::Value],
    ) -> Result<(), PublicProviderRunError> {
        let mut state = self.state.lock().unwrap();
        if state.turn_pending {
            return Err(PublicProviderRunError::Failed("turn not active".into()));
        }
        state.steers.push((message_id.into(), prompt.into()));
        Ok(())
    }

    fn respond_codex_control(
        &self,
        _: &str,
        request_key: &str,
        decision: gent_drivers::codex_control::CodexControlDecision,
        _: Option<serde_json::Value>,
    ) -> Result<(), PublicProviderRunError> {
        self.state
            .lock()
            .unwrap()
            .controls
            .push((request_key.into(), decision));
        Ok(())
    }
}
#[derive(Debug)]
pub(crate) struct Resolver;

impl PublicProviderResolver for Resolver {
    fn resolve(&self, provider: &str) -> Result<RunVersionLock, PublicProviderRunError> {
        (provider == "codex")
            .then(lock)
            .ok_or(PublicProviderRunError::CompatibilityDenied)
    }
}
pub(crate) fn lock() -> RunVersionLock {
    RunVersionLock {
        provider: "codex".into(),
        canonical_path: "/verified/codex".into(),
        file_identity: "1:2".into(),
        digest_sha256: "a".repeat(64),
        version: "0.144.1".into(),
        compatibility_entry: "codex-0.144.1".into(),
    }
}
pub(crate) fn compatibility() -> CompatibilityAssessment {
    let key = SigningKey::from_bytes(&[7; 32]);
    let payload = CompatibilityManifest {
        manifest_version: 1,
        expires_at_unix_seconds: 20,
        entries: vec![CompatibilityEntry {
            id: "codex-0.144.1".into(),
            provider: "codex".into(),
            version: "0.144.1".into(),
            digest_sha256: "a".repeat(64),
            revoked: false,
        }],
    };
    let manifest = SignedCompatibilityManifest {
        key_id: "test".into(),
        signature_hex: hex::encode(key.sign(&serde_json::to_vec(&payload).unwrap()).to_bytes()),
        payload,
    };
    let mut keys = TrustedKeySet::default();
    keys.trust("test", key.verifying_key());
    CompatibilityAssessment::configured(
        keys.clone(),
        CachedCompatibilityManifest::verify(manifest, &keys, 1).unwrap(),
        10,
    )
}

pub(crate) fn profile(
    compatibility: &CompatibilityAssessment,
) -> crate::authority_profile::ValidatedAuthorityProfile {
    AuthorityProfileConfig {
        public_drivers: PublicDriverRequest::Approved(PublicDriverApproval {
            evidence_reference: "approved-evidence".into(),
            compatibility_manifest_sha256: compatibility.manifest_sha256().unwrap(),
        }),
        ..AuthorityProfileConfig::default()
    }
    .validate()
    .unwrap()
}

pub(crate) fn selection() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Codex,
        model: "gpt-5.6".into(),
        effort: AgentChatEffort::Medium,
        mode: AgentChatMode::Agent,
    }
}

pub(crate) fn assert_prepared_options(runner: &Runner) {
    let expected = CodexTurnOptions::from_selection_with_permissions(
        &selection(),
        Some("/workspace-a"),
        gent_types::PermissionMode::AskEveryTime,
    )
    .unwrap();
    let state = runner.state.lock().unwrap();
    assert_eq!(
        state.pending.as_ref().map(|entry| &entry.1.turn_options),
        Some(&expected)
    );
    assert_eq!(
        state
            .pending
            .as_ref()
            .map(|entry| entry.1.mcp_servers.clone()),
        Some(None)
    );
}
