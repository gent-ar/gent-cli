use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use gent_drivers::claude_control::ClaudePermissionBehavior;
use gent_drivers::claude_runner::ClaudeRunnerEffect;
use gent_drivers::claude_turn_options::ClaudeTurnOptions;
use gent_drivers::codex_control::CodexControlDecision;
use gent_drivers::codex_prompt_runner::CodexPromptStart;
use gent_drivers::codex_runner::CodexRunnerEffect;
use gent_drivers::codex_session::{CodexSteerOutcome, CodexTurnOptions};
use gent_drivers::interrupt::ProcessTreeSignal;
use gent_drivers::public_protocol::PublicWireFact;
use gent_ports::{PublicProviderResolver, PublicProviderRunError, PublicProviderRunner};
use gent_types::{NormalizedLifecycleSignal, RunVersionLock, TurnPhase};
use serde_json::Value;

use crate::claude_prompt_lifecycle::{ClaudePromptExecution, ClaudePromptStart};
use crate::codex_prompt_lifecycle::CodexPromptExecution;

type Done = Result<(), PublicProviderRunError>;

#[derive(Clone, Debug)]
enum Step {
    Session(String),
    Took(String),
    Returned(String),
    Ended(TurnPhase),
    Exited,
}

#[derive(Debug, Default)]
struct Session {
    running: bool,
    written: VecDeque<(String, String)>,
    steps: VecDeque<Step>,
}

#[derive(Debug, Default)]
pub(super) struct Provider {
    pending: BTreeMap<String, String>,
    sessions: BTreeMap<String, Session>,
    pub(super) consumed: Vec<String>,
    pub(super) next_launch_fails: bool,
}

impl Provider {
    fn launch(&mut self, run_id: &str) -> Done {
        let text = self.pending.remove(run_id).expect("a prepared prompt");
        if std::mem::take(&mut self.next_launch_fails) {
            return Err(PublicProviderRunError::Failed("launch refused".into()));
        }
        let session = self.sessions.entry(run_id.into()).or_default();
        session
            .steps
            .push_back(Step::Session(format!("session-{run_id}")));
        session.running = true;
        self.consumed.push(text);
        Ok(())
    }

    fn submit(&mut self, run_id: &str, text: &str) -> Done {
        self.sessions.get_mut(run_id).expect("a session").running = true;
        self.consumed.push(text.into());
        Ok(())
    }

    fn steer(&mut self, run_id: &str, message_id: &str, text: &str) -> Done {
        let session = self.sessions.get_mut(run_id).expect("a session");
        session.written.push_back((message_id.into(), text.into()));
        Ok(())
    }

    fn poll(&mut self, run_id: &str) -> Option<Vec<Step>> {
        let session = self.sessions.get_mut(run_id)?;
        let steps = session.steps.drain(..).collect::<Vec<_>>();
        if steps.iter().any(|step| matches!(step, Step::Exited)) {
            self.sessions.remove(run_id);
        }
        (!steps.is_empty()).then_some(steps)
    }

    pub(super) fn running(&self) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, session)| session.running)
            .map(|(run_id, _)| run_id.clone())
    }

    pub(super) fn take(&mut self, run_id: &str) -> bool {
        let session = self.sessions.get_mut(run_id).expect("a session");
        let Some((message_id, text)) = session.written.pop_front() else {
            return false;
        };
        session.steps.push_back(Step::Took(message_id));
        self.consumed.push(text);
        true
    }

    pub(super) fn end(&mut self, run_id: &str, phase: TurnPhase) {
        let session = self.sessions.get_mut(run_id).expect("a session");
        if !session.running {
            return;
        }
        session.running = false;
        for (message_id, _) in std::mem::take(&mut session.written) {
            session.steps.push_back(Step::Returned(message_id));
        }
        session.steps.push_back(Step::Ended(phase));
    }

    pub(super) fn run_written_as_next_turn(&mut self, run_id: &str) {
        let session = self.sessions.get_mut(run_id).expect("a session");
        if !session.written.is_empty() {
            session.steps.push_back(Step::Ended(TurnPhase::Ready));
            self.take(run_id);
        }
    }

    pub(super) fn exit(&mut self, run_id: &str) {
        let session = self.sessions.get_mut(run_id).expect("a session");
        session.running = false;
        session.written.clear();
        session.steps.push_back(Step::Exited);
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ModelRunner(Arc<Mutex<Provider>>);

impl ModelRunner {
    pub(super) fn provider(&self) -> MutexGuard<'_, Provider> {
        self.0.lock().unwrap()
    }
}

fn ended(phase: TurnPhase) -> PublicWireFact {
    PublicWireFact::Lifecycle(NormalizedLifecycleSignal::RootPhase { phase })
}

impl PublicProviderRunner for ModelRunner {
    fn start(&self, run_id: &str, _: &RunVersionLock) -> Done {
        self.provider().launch(run_id)
    }
    fn resume(&self, run_id: &str, _: &RunVersionLock, _: &str) -> Done {
        self.provider().launch(run_id)
    }
    fn interrupt(&self, _: &str) -> Done {
        Ok(())
    }
}

impl ClaudePromptExecution for ModelRunner {
    fn prepare_claude_prompt(&self, run_id: String, start: ClaudePromptStart) -> Done {
        self.provider().pending.insert(run_id, start.prompt);
        Ok(())
    }
    fn cancel_claude_prompt(&self, run_id: &str) {
        self.provider().pending.remove(run_id);
    }
    fn poll_claude_prompt(
        &self,
        run_id: &str,
    ) -> Result<Option<Vec<ClaudeRunnerEffect>>, PublicProviderRunError> {
        Ok(self.provider().poll(run_id).map(|steps| {
            steps
                .into_iter()
                .map(|step| match step {
                    Step::Session(provider_session_id) => {
                        ClaudeRunnerEffect::Fact(PublicWireFact::SessionStarted {
                            provider_session_id,
                        })
                    }
                    Step::Took(message_id) => ClaudeRunnerEffect::MessageStarted { message_id },
                    Step::Returned(message_id) => {
                        ClaudeRunnerEffect::MessageCancelled { message_id }
                    }
                    Step::Ended(phase) => ClaudeRunnerEffect::Fact(ended(phase)),
                    Step::Exited => ClaudeRunnerEffect::Exited { code: Some(1) },
                })
                .collect()
        }))
    }
    fn has_claude_session(&self, run_id: &str) -> bool {
        self.provider().sessions.contains_key(run_id)
    }
    fn release_claude_session(&self, run_id: &str) -> Done {
        self.provider().sessions.remove(run_id);
        Ok(())
    }
    fn submit_claude_prompt(&self, run_id: &str, _: &str, prompt: &str, _: &[Value]) -> Done {
        self.provider().submit(run_id, prompt)
    }
    fn steer_claude_prompt(&self, run_id: &str, id: &str, prompt: &str, _: &[Value]) -> Done {
        self.provider().steer(run_id, id, prompt)
    }
    fn signal_claude_process(&self, _: &str, _: ProcessTreeSignal) -> Done {
        Ok(())
    }
    fn interrupt_claude_turn(&self, run_id: &str) -> Done {
        self.provider().end(run_id, TurnPhase::Interrupted);
        Ok(())
    }
    fn apply_claude_selection(
        &self,
        _: &str,
        _: &str,
        _: &ClaudeTurnOptions,
    ) -> Result<Vec<String>, PublicProviderRunError> {
        Ok(Vec::new())
    }
    fn withdraw_claude_prompt(&self, _: &str, _: &str) -> Done {
        Ok(())
    }
    fn respond_claude_permission(
        &self,
        _: &str,
        _: &str,
        _: ClaudePermissionBehavior,
        _: bool,
    ) -> Done {
        Ok(())
    }
}

impl CodexPromptExecution for ModelRunner {
    fn prepare_codex_prompt(&self, run_id: String, _: String, start: CodexPromptStart) -> Done {
        self.provider().pending.insert(run_id, start.prompt);
        Ok(())
    }
    fn cancel_codex_prompt(&self, run_id: &str) {
        self.provider().pending.remove(run_id);
    }
    fn poll_codex_prompt(
        &self,
        run_id: &str,
    ) -> Result<Option<Vec<CodexRunnerEffect>>, PublicProviderRunError> {
        Ok(self.provider().poll(run_id).map(|steps| {
            steps
                .into_iter()
                .map(|step| match step {
                    Step::Session(provider_session_id) => {
                        CodexRunnerEffect::Fact(PublicWireFact::SessionStarted {
                            provider_session_id,
                        })
                    }
                    Step::Took(message_id) => {
                        CodexRunnerEffect::Steer(CodexSteerOutcome::Consumed { message_id })
                    }
                    Step::Returned(message_id) => {
                        CodexRunnerEffect::Steer(CodexSteerOutcome::Unconfirmed { message_id })
                    }
                    Step::Ended(phase) => CodexRunnerEffect::Fact(ended(phase)),
                    Step::Exited => CodexRunnerEffect::Exited { code: Some(1) },
                })
                .collect()
        }))
    }
    fn has_codex_session(&self, run_id: &str) -> bool {
        self.provider().sessions.contains_key(run_id)
    }
    fn codex_turn_steerable(&self, run_id: &str) -> bool {
        self.provider()
            .sessions
            .get(run_id)
            .is_some_and(|session| session.running)
    }
    fn release_codex_session(&self, run_id: &str) -> Done {
        self.provider().sessions.remove(run_id);
        Ok(())
    }
    fn refresh_codex_mcp_config(&self, _: &str) -> Result<bool, PublicProviderRunError> {
        Ok(false)
    }
    fn codex_mcp_servers(&self) -> Result<Option<Value>, PublicProviderRunError> {
        Ok(None)
    }
    fn submit_codex_prompt(
        &self,
        run_id: &str,
        prompt: &str,
        _: &[Value],
        _: Option<&str>,
    ) -> Done {
        self.provider().submit(run_id, prompt)
    }
    fn signal_codex_process(&self, run_id: &str, _: ProcessTreeSignal) -> Done {
        self.provider().exit(run_id);
        Ok(())
    }
    fn interrupt_codex_turn(&self, run_id: &str) -> Done {
        self.provider().end(run_id, TurnPhase::Interrupted);
        Ok(())
    }
    fn steer_codex_turn(&self, run_id: &str, id: &str, prompt: &str, _: &[Value]) -> Done {
        self.provider().steer(run_id, id, prompt)
    }
    fn update_codex_settings(
        &self,
        _: &str,
        _: &CodexTurnOptions,
    ) -> Result<bool, PublicProviderRunError> {
        Ok(false)
    }
    fn respond_codex_control(
        &self,
        _: &str,
        _: &str,
        _: CodexControlDecision,
        _: Option<Value>,
    ) -> Done {
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct ModelResolver;

impl PublicProviderResolver for ModelResolver {
    fn resolve(&self, provider: &str) -> Result<RunVersionLock, PublicProviderRunError> {
        Ok(match provider {
            "claude" => crate::claude_prompt_lifecycle_tests::lock(),
            _ => crate::codex_prompt_lifecycle_tests::lock(),
        })
    }
}
