use gent_protocol::ProviderAuthFrame;
use gent_types::{
    AgentChatProvider, ProviderAccountSignOut, ProviderAuthLifecycle, ProviderAuthProvider,
    RunVersionLock,
};

use super::provider_auth_check::unlocked;
use super::provider_auth_process::{
    authentication, exit_code_bounded, identified_lock, launch, logout_arguments,
};
use super::provider_auth_session::ProviderAuthSession;
use super::{StandaloneProviderAuthPort, recover};

impl StandaloneProviderAuthPort {
    pub(crate) fn for_home(&self, home: gent_drivers::ProviderHome) -> Self {
        Self {
            home,
            sessions: std::sync::Arc::default(),
            checks: std::sync::Arc::default(),
            ..self.clone()
        }
    }

    pub(crate) fn end_logins(&self) {
        for mut session in std::mem::take(&mut *recover(&self.sessions)) {
            session.settle(ProviderAuthLifecycle::Cancelled);
        }
    }

    pub(crate) fn sign_out(
        &self,
        provider: AgentChatProvider,
    ) -> Result<ProviderAccountSignOut, String> {
        let provider = match provider {
            AgentChatProvider::Claude => ProviderAuthProvider::Claude,
            AgentChatProvider::Codex => ProviderAuthProvider::Codex,
            AgentChatProvider::Claurst => return Ok(ProviderAccountSignOut::NotConfirmed),
        };
        let observed = self
            .existing_executable(provider)
            .ok_or_else(|| "the provider is not installed".to_owned())
            .and_then(|executable| self.identified(provider, &executable))
            .and_then(|lock| self.run_logout(provider, &lock));
        if observed == Ok(ProviderAuthLifecycle::Unauthenticated) {
            return Ok(ProviderAccountSignOut::SignedOut);
        }
        self.control()?
            .acquire_operation()
            .map(|_| ProviderAccountSignOut::NotConfirmed)
            .map_err(|_| "gentd is stopping".into())
    }

    fn identified(
        &self,
        provider: ProviderAuthProvider,
        executable: &std::path::Path,
    ) -> Result<RunVersionLock, String> {
        identified_lock(
            provider,
            executable,
            self.probe_timeout,
            &self.home,
            self.control()?,
        )
        .map_err(|_| "provider sign-out could not identify the provider".to_owned())
    }

    fn run_logout(
        &self,
        provider: ProviderAuthProvider,
        lock: &RunVersionLock,
    ) -> Result<ProviderAuthLifecycle, String> {
        let control = self.control()?;
        forget_captured_credentials();
        let process = launch(
            provider,
            lock,
            logout_arguments(provider),
            &self.home,
            control,
        )?;
        exit_code_bounded(&process, self.probe_timeout)
            .map_err(|_| "provider sign-out did not finish".to_owned())?;
        forget_captured_credentials();
        authentication(provider, lock, self.probe_timeout, &self.home, control)
            .map_err(|_| "provider sign-out could not be verified".to_owned())
    }

    pub(super) fn logout(
        &self,
        request_id: String,
        provider: ProviderAuthProvider,
    ) -> Result<ProviderAuthFrame, String> {
        let Some(executable) = self.existing_executable(provider) else {
            return Ok(ProviderAuthFrame::Status {
                request_id,
                status: unlocked(provider, ProviderAuthLifecycle::NotInstalled),
            });
        };
        let lock = self.identified(provider, &executable)?;
        let mut sessions = recover(&self.sessions);
        if let Some(index) = sessions.iter().position(|item| item.provider == provider) {
            sessions
                .remove(index)
                .settle(ProviderAuthLifecycle::Cancelled);
        }
        let lifecycle = self.run_logout(provider, &lock)?;
        let session = ProviderAuthSession::new(
            provider,
            lock,
            lifecycle,
            self.home.clone(),
            self.lifecycle_control.clone(),
        );
        let status = session.status();
        sessions.push(session);
        Ok(ProviderAuthFrame::Status { request_id, status })
    }
}

fn forget_captured_credentials() {
    #[cfg(windows)]
    crate::provider_egress::forget_credentials();
}
